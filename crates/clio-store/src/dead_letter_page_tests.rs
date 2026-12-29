// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the content-free dead-letter listing on both backends.
//!
//! ## Owns
//! - Rows, byte order, paging, bank isolation, and status filter of
//!   `dead_letter_open_page`
//!
//! ## Does not own
//! - The row writes and reopen rules (`sqlite_sync_state_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the listed rows, their order, or their paging change.
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{DekProvider, LocalDevKms};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sync_store::{DeadLetterStatus, OpenDeadLetter, SyncDeadLetterRow, SyncStore};
use std::sync::Arc;

fn kms() -> Arc<dyn DekProvider> {
    Arc::new(LocalDevKms::new())
}

fn run_page(store: &dyn SyncStore) {
    // `m-B` sorts before `m-a` in byte order and after it in most locales.
    for (bank, id, seen) in [
        ("bank-a", "m-late", "2026-01-03T00:00:00Z"),
        ("bank-a", "m-a", "2026-01-02T00:00:00Z"),
        ("bank-a", "m-B", "2026-01-02T00:00:00Z"),
        ("bank-b", "m-first", "2026-01-01T00:00:00Z"),
        ("bank-c", "m-other", "2026-01-01T00:00:00Z"),
        ("bank-a", "m-skipped", "2026-01-01T00:00:00Z"),
    ] {
        store
            .dead_letter_open(&SyncDeadLetterRow {
                sync_mutation_id: id.into(),
                bank_id: bank.into(),
                reason_code: "malformed".into(),
                detail: "secret-detail".into(),
                envelope_json: r#"{"content":"secret-envelope"}"#.into(),
                status: DeadLetterStatus::Open,
                first_seen: seen.into(),
                last_error: Some("secret-error".into()),
                updated_at: None,
                copy_owner: None,
            })
            .expect("open");
    }
    assert!(
        store
            .dead_letter_ack_skip("bank-a", "m-skipped", "2026-01-04T00:00:00Z")
            .expect("skip")
    );
    let row = |bank: &str, id: &str, day: u8| OpenDeadLetter {
        sync_mutation_id: id.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        first_seen: format!("2026-01-0{day}T00:00:00Z"),
    };
    let banks = ["bank-a".to_owned(), "bank-b".to_owned()];
    let page = |limit, offset| {
        store
            .dead_letter_open_page(&banks, limit, offset)
            .expect("page")
    };
    let all = vec![
        row("bank-b", "m-first", 1),
        row("bank-a", "m-B", 2),
        row("bank-a", "m-a", 2),
        row("bank-a", "m-late", 3),
    ];
    assert_eq!(page(50, 0), (all.clone(), 4));
    assert_eq!(page(2, 1), (all[1..3].to_vec(), 4));
    assert_eq!(page(usize::MAX, usize::MAX), (vec![], 4));
    assert_eq!(
        store
            .dead_letter_open_page(&["bank-none".to_owned()], 50, 0)
            .expect("page"),
        (vec![], 0)
    );
    let json = serde_json::to_string(&page(50, 0).0).expect("json");
    assert!(!json.contains("secret"), "{json}");
}

#[test]
fn sqlite_lists_the_open_dead_letters_without_content() {
    run_page(&SqliteStore::open_in_memory(kms()).unwrap());
}

#[test]
fn postgres_lists_the_open_dead_letters_without_content() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    run_page(&PostgresStore::open(schema.url(), kms()).unwrap());
}
