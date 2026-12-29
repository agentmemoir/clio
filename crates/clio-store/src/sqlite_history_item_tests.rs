// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the correction-chain read on SQLite, and the
//! contract the Postgres twin is held to.
//!
//! ## Owns
//! - Chain, ending, text, not-found and erasure assertions over `item_versions`
//!
//! ## Does not own
//! - Point-in-time filtering (the `temporal_history` façade)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::ItemEnd;
use crate::erase_test_support::{local_kms, memory_item, spec, unique};
use crate::sqlite::SqliteStore;
use crate::{ComplianceStore, CorrectionSpec, HistoryStore, Store};

const LATER: &str = "2026-07-01T00:00:00Z";
const LATEST: &str = "2026-08-01T00:00:00Z";

fn correct(store: &impl Store, bank: &str, prior: &str, next: &str, at: &str) {
    let mut item = memory_item(bank, next, "unused");
    let stored = store.get_memory_item(bank, prior).unwrap().expect("prior");
    item.subject_id = stored.subject_id;
    item.gist = None;
    item.snapshot = Some(serde_json::json!({"entity": "new"}));
    for stamp in [
        &mut item.valid_from,
        &mut item.tx_from,
        &mut item.created_at,
        &mut item.updated_at,
    ] {
        at.clone_into(stamp);
    }
    store
        .correct_item(&CorrectionSpec {
            bank_id: bank.into(),
            prior_item_id: prior.into(),
            new_item: item,
            reason: "fix".into(),
            actor: "agent".into(),
            timestamp: at.into(),
        })
        .expect("correct");
}

fn chain(store: &impl HistoryStore, bank: &str, id: &str) -> Vec<(String, ItemEnd)> {
    let versions = store.item_versions(bank, id).expect("versions");
    versions.into_iter().map(|v| (v.item_id, v.ended)).collect()
}

/// The audit trail lists one chain in the order its history does.
fn assert_audit_order(store: &(impl Store + HistoryStore), bank: &str, named: &str) {
    let versions: Vec<String> = chain(store, bank, named)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let trail = store.audit_trail(bank, named).expect("audit trail");
    let revised: Vec<String> = trail.revisions.into_iter().map(|r| r.item_id).collect();
    assert_eq!(revised, versions, "{named}");
    assert_eq!(trail.lineage_ids, versions, "{named}");
}

/// Chain pointers order the versions, whatever the stamps and ids say.
fn assert_pointer_order(store: &(impl Store + HistoryStore), bank: &str, subject: &str) {
    // Two corrections in one second, under ids that sort against the chain.
    let [oldest, middle, newest] = ["c-oldest", "b-middle", "a-newest"].map(unique);
    let item = memory_item(bank, &oldest, subject);
    store.create_memory_item(&item, "agent").expect("create");
    correct(store, bank, &oldest, &middle, &item.tx_from);
    correct(store, bank, &middle, &newest, &item.tx_from);
    let expected = [
        (oldest, ItemEnd::Corrected),
        (middle.clone(), ItemEnd::Corrected),
        (newest, ItemEnd::Current),
    ];
    assert_eq!(chain(store, bank, &middle), expected);
    assert_audit_order(store, bank, &middle);

    // A replacement recorded before the item it replaced still follows it.
    let [replaced, replacement] = ["z-replaced", "a-replacement"].map(unique);
    let mut earlier = memory_item(bank, &replacement, subject);
    earlier.tx_from = "2026-05-01T00:00:00Z".into();
    store.create_memory_item(&earlier, "agent").expect("create");
    let item = memory_item(bank, &replaced, subject);
    store.create_memory_item(&item, "agent").expect("create");
    store
        .invalidate_item(bank, &replaced, LATER, LATER, Some(&replacement), "agent")
        .expect("invalidate");
    let expected = [
        (replaced, ItemEnd::Invalidated),
        (replacement.clone(), ItemEnd::Current),
    ];
    assert_eq!(chain(store, bank, &replacement), expected);
    assert_audit_order(store, bank, &replacement);
}

pub(crate) fn assert_item_chains(store: &(impl Store + HistoryStore + ComplianceStore)) {
    let (bank, subject) = (unique("chain-bank"), unique("chain-subject"));
    let [first, second, third, replaced, replacement, discarded] = [
        "first",
        "second",
        "third",
        "replaced",
        "replacement",
        "discarded",
    ]
    .map(unique);
    for id in [&first, &replaced, &replacement, &discarded] {
        let item = memory_item(&bank, id, &subject);
        store.create_memory_item(&item, "agent").expect("create");
    }
    correct(store, &bank, &first, &second, LATER);
    correct(store, &bank, &second, &third, LATEST);
    store
        .invalidate_item(&bank, &replaced, LATER, LATER, Some(&replacement), "agent")
        .expect("invalidate");
    store
        .discard_item(&bank, &discarded, "cleanup", LATER, "agent")
        .expect("discard");

    let corrected = [
        (first.clone(), ItemEnd::Corrected),
        (second.clone(), ItemEnd::Corrected),
        (third.clone(), ItemEnd::Current),
    ];
    for named in [&first, &second, &third] {
        assert_eq!(chain(store, &bank, named), corrected, "{named}");
    }
    let swapped = [
        (replaced.clone(), ItemEnd::Invalidated),
        (replacement.clone(), ItemEnd::Current),
    ];
    for named in [&replaced, &replacement] {
        assert_eq!(chain(store, &bank, named), swapped, "{named}");
    }
    assert_eq!(
        chain(store, &bank, &discarded),
        [(discarded.clone(), ItemEnd::Discarded)]
    );

    let versions = store.item_versions(&bank, &third).expect("versions");
    assert_eq!(versions[0].text.as_deref(), Some("secret gist text"));
    assert_eq!(versions[0].valid_from, "2026-06-01T00:00:00Z");
    assert_eq!(versions[0].valid_until.as_deref(), Some(LATER));
    assert_eq!(versions[0].recorded_at, "2026-06-01T00:00:00Z");
    // Without a gist the text is the snapshot.
    assert_eq!(versions[2].text.as_deref(), Some(r#"{"entity":"new"}"#));
    assert_eq!(versions[2].valid_until, None);

    assert_pointer_order(store, &bank, &subject);
    assert_eq!(chain(store, &unique("chain-other"), &first), Vec::new());
    assert_eq!(chain(store, &bank, &unique("unknown")), Vec::new());

    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");
    let erased = store.item_versions(&bank, &first).expect("erased chain");
    assert_eq!(erased.len(), 3);
    assert!(erased.iter().all(|v| v.text.is_none()), "{erased:?}");
}

#[test]
fn sqlite_reads_the_chain_of_one_item() {
    assert_item_chains(&SqliteStore::open_in_memory(local_kms()).expect("sqlite"));
}
