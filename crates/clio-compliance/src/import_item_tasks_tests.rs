// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which staged writes of an import take a task id.
//!
//! ## Owns
//! - The match of the bundle's task ids to typed, opaque and re-keyed rows
//!
//! ## Does not own
//! - The export and import round trip (the `clio-mcp` tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::with_item_tasks;
use crate::bundle::{ExportEntities, OpaqueItem};
use clio_store::{BatchWrite, OpaqueItemRecord};
use clio_types::{ItemKind, MemoryItem};
use serde_json::json;

fn item(id: &str) -> MemoryItem {
    serde_json::from_value(json!({
        "id": id, "bank_id": "from", "subject_id": "s", "kind": ItemKind::Semantic,
        "category": null, "episodic_type": null, "epistemic_kind": "fact",
        "source_type": null, "confidence": null, "admission_score": null, "source_ref": null,
        "snapshot": null, "gist": "a gist", "valid_from": "t0", "valid_until": null,
        "tx_from": "t0", "tx_until": null, "created_at": "t0", "updated_at": "t0",
    }))
    .expect("item")
}

fn opaque() -> (OpaqueItem, OpaqueItemRecord) {
    let entry: OpaqueItem = serde_json::from_value(json!({
        "id": "sealed", "subject_id": "s", "kind": "semantic", "category": null,
        "episodic_type": null, "epistemic_kind": "fact", "source_type": null,
        "confidence": null, "admission_score": null, "source_ref": null, "valid_from": "t0",
        "valid_until": null, "tx_from": "t0", "tx_until": null, "created_at": "t0",
        "updated_at": "t0", "content_cipher": "c",
    }))
    .expect("entry");
    let row = OpaqueItemRecord {
        id: entry.id.clone(),
        bank_id: "into".into(),
        subject_id: entry.subject_id.clone(),
        kind: entry.kind.clone(),
        category: None,
        episodic_type: None,
        epistemic_kind: entry.epistemic_kind.clone(),
        source_type: None,
        confidence: None,
        admission_score: None,
        source_ref: None,
        valid_from: entry.valid_from.clone(),
        valid_until: None,
        tx_from: entry.tx_from.clone(),
        tx_until: None,
        created_at: entry.created_at.clone(),
        updated_at: entry.updated_at.clone(),
        content_cipher: entry.content_cipher.clone(),
    };
    (entry, row)
}

/// The id and task id of each staged item write.
fn tasks_of(staged: &[BatchWrite]) -> Vec<(String, Option<String>)> {
    staged
        .iter()
        .map(|write| {
            let task_id = match write {
                BatchWrite::InTask { task_id, .. } => Some(task_id.clone()),
                _ => None,
            };
            let id = match write.inner() {
                BatchWrite::CreateItem { item, .. } | BatchWrite::UpsertMemoryItem { item, .. } => {
                    item.id.clone()
                }
                BatchWrite::PutOpaqueItem { item, .. } => item.id.clone(),
                other => format!("{other:?}").chars().take(10).collect(),
            };
            (id, task_id)
        })
        .collect()
}

#[test]
fn each_staged_item_write_takes_the_recorded_task() {
    let (entry, row) = opaque();
    let entities = ExportEntities {
        items: vec![item("typed"), item("forced"), item("plain"), item("blank")],
        opaque_items: vec![entry],
        item_tasks: [
            ("typed", "t-1"),
            ("forced", "t-2"),
            ("blank", " "),
            ("sealed", "t-3"),
        ]
        .map(|(id, task)| (id.to_owned(), task.to_owned()))
        .into(),
        ..ExportEntities::default()
    };
    // A restore into the bank `into` re-keys a typed row and keeps an opaque id.
    let staged = |id: &str| {
        let mut moved = item(&format!("{id}#into"));
        moved.bank_id = "into".into();
        moved
    };
    let actor = || "tester".to_owned();
    let writes = vec![
        BatchWrite::CreateItem {
            item: staged("typed"),
            actor: actor(),
        },
        BatchWrite::UpsertMemoryItem {
            item: staged("forced"),
            actor: actor(),
        },
        BatchWrite::CreateItem {
            item: staged("plain"),
            actor: actor(),
        },
        BatchWrite::CreateItem {
            item: staged("blank"),
            actor: actor(),
        },
        BatchWrite::PutOpaqueItem {
            item: row,
            actor: actor(),
        },
        BatchWrite::CloseItem {
            bank_id: "into".into(),
            item_id: "typed#into".into(),
            valid_until: "t1".into(),
            tx_until: "t1".into(),
            replacement_id: None,
            actor: actor(),
        },
    ];
    let expected = [
        ("typed#into", Some("t-1")),
        ("forced#into", Some("t-2")),
        ("plain#into", None),
        ("blank#into", None),
        ("sealed", Some("t-3")),
        ("CloseItem ", None),
    ]
    .map(|(id, task)| (id.to_owned(), task.map(str::to_owned)));
    assert_eq!(
        tasks_of(&with_item_tasks("into", &entities, writes)),
        expected
    );
}
