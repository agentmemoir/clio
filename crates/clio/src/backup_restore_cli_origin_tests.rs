// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the task origin fields through
//! `clio backup create` and `restore` on SQLite.
//!
//! ## Owns
//! - A restored task version keeps its assistant and source memory
//!
//! ## Does not own
//! - The `restore` surface and its exit codes (`backup_restore_cli_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use std::process::ExitCode;
use std::sync::Arc;

use clio_store::{DekProvider, HistoryStore, LocalDevKms, SqliteStore};
use clio_types::{EpisodicType, ItemKind, TaskRecord};
use serde_json::json;

use crate::backup_cli_fixtures::{
    Scratch, ensure_journal, item, key_store_path, populated_store, run_json_in,
};

#[test]
fn a_restored_task_version_keeps_its_origin() {
    let scratch = Scratch::new("restore-origin");
    let db = scratch.join("clio.db");
    populated_store(&db, 1, 1);
    let open = || {
        let kms = LocalDevKms::open_persistent(key_store_path(&db)).expect("key store");
        SqliteStore::open(&db, Arc::new(kms) as Arc<dyn DekProvider>).expect("open")
    };
    let mut carrier = item("task-carrier", "planted");
    carrier.kind = ItemKind::Episodic;
    carrier.category = None;
    carrier.episodic_type = Some(EpisodicType::Task);
    let draft: TaskRecord = serde_json::from_value(json!({
        "id": "task-version", "bank_id": "demo", "item_id": "task-carrier",
        "task_id": "publish-notes", "subject_id": carrier.subject_id, "version": 1,
        "definition": "Publish the release notes", "steps": [], "status": "in_progress",
        "assistant": "writer", "source_memory_id": "item-0000",
        "admission_score": 0.7, "created_at": "t0",
    }))
    .expect("draft");
    open()
        .commit_task_upsert(&carrier, &draft, "harness")
        .expect("task");
    ensure_journal(&scratch);
    let (code, _, err) = run_json_in(&scratch, &["create"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    std::fs::remove_file(&db).expect("remove the target");

    let (code, _, err) = run_json_in(&scratch, &["restore", "--latest", "--yes"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");

    let restored = open().get_task("demo", "publish-notes").expect("read");
    let restored = serde_json::to_value(restored).expect("task");
    assert_eq!(restored["assistant"], "writer", "{restored}");
    assert_eq!(restored["source_memory_id"], "item-0000");
}
