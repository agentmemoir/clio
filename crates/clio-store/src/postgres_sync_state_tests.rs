// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres dead-letter reopen: a reopen keeps the first
//! envelope, and the erased marker always replaces it.
//!
//! ## Owns
//! - Postgres coverage for `dead_letter_open_pg`
//!
//! ## Does not own
//! - The SQLite twin and the shared fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Skips only through the
//! shared Postgres gate when no database is reachable.

use crate::db_url::postgres_url_from_env;
use crate::erase_test_support::{local_kms, unique};
use crate::pg_lock::lock_pg_test;
use crate::postgres::PostgresStore;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncStore};

fn pg() -> Option<PostgresStore> {
    let url = postgres_url_from_env();
    match PostgresStore::open(url.as_str(), local_kms()) {
        Ok(store) => Some(store),
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("dead-letter reopen", &err);
            None
        }
    }
}

#[test]
fn postgres_dead_letter_reopen_keeps_content_out_once_erased() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-dlq-bank");
    let mut row = SyncDeadLetterRow {
        sync_mutation_id: unique("pg-dlq-m"),
        bank_id: bank.clone(),
        reason_code: "malformed".into(),
        detail: "first".into(),
        envelope_json: r#"{"content":"first-envelope"}"#.into(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
    };
    let envelope = |s: &PostgresStore| {
        s.dead_letter_list(&bank, DeadLetterStatus::Open, 10)
            .expect("list")
            .remove(0)
            .envelope_json
    };
    store.dead_letter_open(&row).expect("open");
    row.envelope_json = r#"{"content":"second-envelope"}"#.into();
    store.dead_letter_open(&row).expect("reopen");
    assert_eq!(envelope(&store), r#"{"content":"first-envelope"}"#);
    row.envelope_json = crate::ERASED_SYNC_PAYLOAD.into();
    row.reason_code = "erased_subject".into();
    store.dead_letter_open(&row).expect("reopen erased");
    assert_eq!(envelope(&store), crate::ERASED_SYNC_PAYLOAD);
    row.envelope_json = r#"{"content":"first-envelope"}"#.into();
    store.dead_letter_open(&row).expect("reopen with content");
    assert_eq!(envelope(&store), crate::ERASED_SYNC_PAYLOAD);
}
