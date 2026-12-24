// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres sync state: the dead-letter reopen keeps the
//! first envelope until the erased marker replaces it, and the journal, cursor,
//! conflict, dead-letter and erasure-probe reads return what was written.
//!
//! ## Owns
//! - Postgres coverage for the `postgres_sync_state` bodies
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
use crate::sync_store::{
    DeadLetterStatus, SyncConflictRow, SyncDeadLetterRow, SyncJournalRow, SyncStore,
};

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
        copy_owner: None,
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

#[test]
fn postgres_sync_state_reads_back_what_was_written() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-state-bank");
    let mutation = unique("pg-state-m");
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: mutation.clone(),
            bank_id: bank.clone(),
            entity_kind: "item".into(),
            entity_id: "i-1".into(),
            op: "upsert".into(),
            transaction_time: "2026-01-01T00:00:00Z".into(),
            device_id: "dev-a".into(),
            content_hash: "h1".into(),
            content_sealed: None,
            client_encrypted: false,
            admission_receipt: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            copy_owner: None,
        })
        .expect("append");
    assert!(store.journal_get(&bank, &mutation).expect("get").is_some());
    assert_eq!(
        store.journal_list_since(&bank, 0, 10).expect("list").len(),
        1
    );
    assert_eq!(store.journal_max_seq(&bank).expect("max"), 1);
    assert!(
        store
            .journal_apply_guard_hit(&bank, "item", "i-1", "upsert", "h1")
            .expect("guard")
    );

    assert_eq!(store.cursor_get(&bank, "push").expect("get"), None);
    store.cursor_set(&bank, "push", "tok").expect("set");
    assert_eq!(
        store.cursor_get(&bank, "push").expect("get"),
        Some("tok".into())
    );

    store
        .conflict_insert(&SyncConflictRow {
            bank_id: bank.clone(),
            entity_kind: "item".into(),
            entity_id: "i-1".into(),
            winner_mutation_id: unique("pg-state-w"),
            loser_mutation_id: unique("pg-state-l"),
            winner_transaction_time: "2026-01-02T00:00:00Z".into(),
            loser_transaction_time: "2026-01-01T00:00:00Z".into(),
            winner_device_id: "dev-a".into(),
            loser_device_id: "dev-b".into(),
            created_at: "2026-01-02T00:00:00Z".into(),
        })
        .expect("conflict");
    assert_eq!(store.conflict_list(&bank, 10).expect("list").len(), 1);
    assert_eq!(store.conflict_count(&bank).expect("count"), 1);

    let dead = unique("pg-state-d");
    assert_eq!(store.dead_letter_status(&dead).expect("status"), None);
    store
        .dead_letter_open(&SyncDeadLetterRow {
            sync_mutation_id: dead.clone(),
            bank_id: bank.clone(),
            reason_code: "malformed".into(),
            detail: "never applied".into(),
            envelope_json: "{}".into(),
            status: DeadLetterStatus::Open,
            first_seen: "2026-01-01T00:00:00Z".into(),
            last_error: None,
            updated_at: None,
            copy_owner: None,
        })
        .expect("open");
    assert_eq!(
        store.dead_letter_status(&dead).expect("status"),
        Some(DeadLetterStatus::Open)
    );
    assert_eq!(
        store
            .dead_letter_count(&bank, DeadLetterStatus::Open)
            .expect("count"),
        1
    );
    assert!(
        store
            .dead_letter_ack_skip(&dead, "2026-01-02T00:00:00Z")
            .expect("ack")
    );

    assert!(
        !store
            .subject_is_shredded(&bank, &unique("pg-state-subject"))
            .expect("probe")
    );
    assert!(!store.persona_context_erased(&bank).expect("probe"));
}

/// A redelivery of an operator-acked id keeps the row acked.
#[test]
fn postgres_dead_letter_reopen_keeps_an_acked_row_acked() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let row = SyncDeadLetterRow {
        sync_mutation_id: unique("pg-dlq-acked"),
        bank_id: unique("pg-dlq-acked-bank"),
        reason_code: "malformed".into(),
        detail: "first".into(),
        envelope_json: "{}".into(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    };
    store.dead_letter_open(&row).expect("open");
    store
        .dead_letter_ack_skip(&row.sync_mutation_id, "2026-06-03T00:00:00Z")
        .expect("ack");
    store.dead_letter_open(&row).expect("reopen");
    assert_eq!(
        store
            .dead_letter_status(&row.sync_mutation_id)
            .expect("status"),
        Some(DeadLetterStatus::AckedSkip),
        "a redelivery must not reopen an acked row"
    );
}

/// The Postgres journal page read stops after the row whose stored payload
/// brings the sum to the byte budget, and the ack probe answers for an open
/// dead letter in its own bank only.
#[test]
fn postgres_page_read_and_ack_probe_are_bounded() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-page-bank");
    for n in 0..4 {
        store
            .journal_append(&SyncJournalRow {
                seq: 0,
                sync_mutation_id: unique(&format!("pg-page-m{n}")),
                bank_id: bank.clone(),
                entity_kind: "item".into(),
                entity_id: format!("i-{n}"),
                op: "upsert".into(),
                transaction_time: "2026-01-01T00:00:00Z".into(),
                device_id: "dev-a".into(),
                content_hash: format!("h-{n}"),
                content_sealed: Some("x".repeat(1000)),
                client_encrypted: true,
                admission_receipt: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                copy_owner: None,
            })
            .expect("append");
    }
    let page = |max: usize| store.journal_page_since(&bank, 0, 10, max).expect("page");
    assert_eq!(page(2500).len(), 3);
    assert_eq!(page(1).len(), 1);
    assert_eq!(page(usize::MAX).len(), 4);
    let id = unique("pg-probe-m");
    store
        .dead_letter_open(&SyncDeadLetterRow {
            sync_mutation_id: id.clone(),
            bank_id: bank.clone(),
            reason_code: "malformed".into(),
            detail: "fixture".into(),
            envelope_json: "{}".into(),
            status: DeadLetterStatus::Open,
            first_seen: "2026-01-01T00:00:00Z".into(),
            last_error: None,
            updated_at: None,
            copy_owner: None,
        })
        .expect("open");
    assert!(store.dead_letter_open_in_bank(&bank, &id).expect("probe"));
    assert!(
        !store
            .dead_letter_open_in_bank("pg-other-bank", &id)
            .expect("probe")
    );
}
