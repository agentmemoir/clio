// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the task origin fields through a PostgreSQL
//! dump and restore.
//!
//! ## Owns
//! - A restored task version keeps its assistant and source memory
//!
//! ## Does not own
//! - The restore transaction and its refusals (`postgres_restore_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use std::sync::Arc;

use clio_types::{EpisodicType, TaskRecord};

use super::tests::{base_url, empty_target, restore_tables};
use crate::dek::{DekProvider, LocalDevKms};
use crate::migrate::map_db_err;
use crate::postgres_backup_model::PgTable;
use crate::postgres_dump::snapshot_postgres_into;
use crate::postgres_restore::{PostgresRestoreRequest, restore_postgres};
use crate::sqlite::sqlite_history_tests::{item, task_draft};
use crate::{HistoryStore, PostgresStore, ScopedSchema, lock_pg_test};

#[test]
fn postgres_a_restored_task_version_keeps_its_origin() {
    let _guard = lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let source = ScopedSchema::new(&base_url());
    let store = PostgresStore::open(source.url(), Arc::clone(&kms)).expect("source");
    let mut draft = serde_json::to_value(task_draft("origin", "carrier")).expect("draft");
    draft["assistant"] = "writer".into();
    draft["source_memory_id"] = "a-memory".into();
    let draft: TaskRecord = serde_json::from_value(draft).expect("draft");
    let carrier = item("carrier", "origin", EpisodicType::Task, false);
    store
        .commit_task_upsert(&carrier, &draft, "agent")
        .expect("task");
    drop(store);

    let dir = crate::test_unique::scratch_dir("clio-restore-origin");
    let mut paths = Vec::new();
    let facts = snapshot_postgres_into(source.url(), &mut |table: &PgTable, ordinal| {
        let path = dir.join(format!("{ordinal:03}_{}.txt", table.name));
        let file = std::fs::File::create(&path).map_err(|e| map_db_err("stage", e))?;
        paths.push(path.clone());
        Ok((path, file))
    })
    .expect("dump");
    let (target, schema) = empty_target(&base_url());
    restore_postgres(&PostgresRestoreRequest {
        url: target.url().to_owned(),
        schema,
        tables: restore_tables(&facts, &paths),
    })
    .expect("restore");
    let _ = std::fs::remove_dir_all(dir);

    let store = PostgresStore::open(target.url(), kms).expect("target");
    let restored = store.get_task("origin", "task-a").expect("read");
    let restored = serde_json::to_value(restored).expect("task");
    assert_eq!(restored["assistant"], "writer", "{restored}");
    assert_eq!(restored["source_memory_id"], "a-memory");
}
