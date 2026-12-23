// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the dead letters of refused pushes on both backends: the
//! row and byte limits, what frees room, and what the limit never touches.
//!
//! ## Owns
//! - Coverage for the `refused_push` statements
//! - The proof that the envelope readers accept a content-free record
//!
//! ## Does not own
//! - The push route that calls the statement (`clio-sync`)
//! - The uncapped dead letter (`sqlite_sync_state_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Skips Postgres only
//! through the shared gate when no database is reachable.

use super::{
    REFUSE_PG, REFUSE_SQLITE, REFUSED_PUSH_MAX_BYTES, REFUSED_PUSH_MAX_ROWS, REFUSED_SYNC_PAYLOAD,
};
use crate::erase_test_support::{local_kms, unique};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sqlite::sqlite_history_tests::store as sqlite;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncStore};

const CONTENT: &str = r#"{"content":"kept"}"#;

fn row(bank: &str, id: &str, envelope: &str) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: format!("{bank}-{id}"),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "refused".into(),
        envelope_json: envelope.into(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-01-01T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    }
}

fn open_rows(store: &dyn SyncStore, bank: &str) -> Vec<SyncDeadLetterRow> {
    store
        .dead_letter_list(bank, DeadLetterStatus::Open, 10_000)
        .expect("list")
}

fn holds_the_row_limit(store: &dyn SyncStore) {
    let bank = unique("refused-rows");
    let refuse = |id: &str| {
        store
            .dead_letter_open_refused(&row(&bank, id, REFUSED_SYNC_PAYLOAD))
            .expect("refuse")
    };
    // A dead letter this node keeps for a row it pulled uses none of the room.
    store
        .dead_letter_open(&row(&bank, "pulled", CONTENT))
        .expect("open");
    for n in 0..REFUSED_PUSH_MAX_ROWS {
        assert!(refuse(&format!("m-{n}")), "row {n} is within the limit");
    }
    assert!(!refuse("m-over"), "a new id past the limit is not stored");
    assert!(refuse("m-0"), "an id already stored is updated in place");
    let kept = usize::try_from(REFUSED_PUSH_MAX_ROWS).expect("limit") + 1;
    assert_eq!(open_rows(store, &bank).len(), kept);
    // The limit is per bank, and never stops a dead letter for a pulled row.
    let other = row(&unique("refused-other"), "m", REFUSED_SYNC_PAYLOAD);
    assert!(store.dead_letter_open_refused(&other).expect("other bank"));
    store
        .dead_letter_open(&row(&bank, "pulled-2", CONTENT))
        .expect("open past the limit");
    assert_eq!(open_rows(store, &bank).len(), kept + 1);
    // An operator who acknowledges a refusal makes room for the next one.
    let acked = format!("{bank}-m-1");
    assert!(
        store
            .dead_letter_ack_skip(&acked, "2026-01-02T00:00:00Z")
            .expect("ack")
    );
    assert!(refuse("m-over"));
    assert!(refuse("m-1"));
    assert_eq!(
        store.dead_letter_status(&acked).expect("status"),
        Some(DeadLetterStatus::AckedSkip),
        "a repeated refusal leaves an acknowledged row acknowledged"
    );
}

fn holds_the_byte_limit(store: &dyn SyncStore) {
    let bank = unique("refused-bytes");
    let mut first = row(&bank, "m-0", REFUSED_SYNC_PAYLOAD);
    first.detail.clear();
    let mut second = row(&bank, "m-1", REFUSED_SYNC_PAYLOAD);
    second.detail.clear();
    // A two-byte character: the limit counts bytes, not characters.
    let fixed = first.sync_mutation_id.len() + REFUSED_SYNC_PAYLOAD.len();
    let max = usize::try_from(REFUSED_PUSH_MAX_BYTES).expect("limit");
    let half = max / 2 - fixed;
    first.detail = "\u{e9}".repeat(half / 2) + &"x".repeat(half % 2);
    second.detail = "x".repeat(half + 1);
    assert!(store.dead_letter_open_refused(&first).expect("first"));
    assert!(!store.dead_letter_open_refused(&second).expect("one over"));
    second.detail.pop();
    assert!(store.dead_letter_open_refused(&second).expect("exact fit"));
}

fn keeps_an_envelope_already_stored(store: &dyn SyncStore) {
    let bank = unique("refused-kept");
    store
        .dead_letter_open(&row(&bank, "m", CONTENT))
        .expect("open");
    let envelope = || open_rows(store, &bank).remove(0).envelope_json;
    let refused = row(&bank, "m", REFUSED_SYNC_PAYLOAD);
    assert!(store.dead_letter_open_refused(&refused).expect("refuse"));
    assert_eq!(envelope(), CONTENT);
    let erased = row(&bank, "m", crate::ERASED_SYNC_PAYLOAD);
    assert!(store.dead_letter_open_refused(&erased).expect("erased"));
    assert_eq!(envelope(), crate::ERASED_SYNC_PAYLOAD);
}

/// The dead-letter key is the mutation id alone, so two banks can meet on one.
fn leaves_another_banks_row_alone(store: &dyn SyncStore) {
    let bank = unique("refused-owner");
    store
        .dead_letter_open(&row(&bank, "m", CONTENT))
        .expect("open");
    let before = open_rows(store, &bank);
    let other = unique("refused-guest");
    for envelope in [REFUSED_SYNC_PAYLOAD, crate::ERASED_SYNC_PAYLOAD] {
        let mut refused = row(&bank, "m", envelope);
        refused.bank_id.clone_from(&other);
        refused.reason_code = "stale_envelope".into();
        refused.detail = "from another bank".into();
        assert!(!store.dead_letter_open_refused(&refused).expect("refuse"));
        assert_eq!(open_rows(store, &bank), before, "{envelope}");
    }
    assert_eq!(open_rows(store, &other), Vec::new());
}

#[test]
fn refused_pushes_are_limited_on_sqlite() {
    let store = sqlite();
    holds_the_row_limit(&store);
    holds_the_byte_limit(&store);
    keeps_an_envelope_already_stored(&store);
    leaves_another_banks_row_alone(&store);
}

#[test]
fn postgres_refused_pushes_are_limited() {
    let _guard = crate::pg_lock::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = match PostgresStore::open(url.as_str(), local_kms()) {
        Ok(store) => store,
        Err(err) => return crate::pg_skip::unreachable_pg_or_skip("refused pushes", &err),
    };
    holds_the_row_limit(&store);
    holds_the_byte_limit(&store);
    keeps_an_envelope_already_stored(&store);
    leaves_another_banks_row_alone(&store);
}

/// Erasure and restore read an envelope's owner and its record kind.
#[test]
fn a_content_free_record_names_no_subject_and_no_record_kind() {
    let none: [String; 0] = [];
    assert_eq!(crate::dead_letter_subjects(REFUSED_SYNC_PAYLOAD), none);
    let kind = crate::sqlite_erase_purge::envelope_entity_kind(REFUSED_SYNC_PAYLOAD);
    assert_eq!(kind, None);
}

const INDEX: &str = "sync_dead_letter_bank_id_content_free_inx";

/// The index only serves a count that repeats its predicate word for word, and
/// the predicate must name the two markers this build writes.
#[test]
fn the_index_and_both_counts_name_the_same_rows() {
    let predicate = format!(
        "status = 'open' AND envelope_json IN ('{}', '{REFUSED_SYNC_PAYLOAD}')",
        crate::ERASED_SYNC_PAYLOAD
    );
    let index = format!("{INDEX}\n  ON sync_dead_letter (bank_id)\nWHERE {predicate};");
    assert!(crate::migrate::SQL_CORE.contains(&index));
    assert!(REFUSE_SQLITE.contains(&predicate));
    assert!(REFUSE_PG.contains(&predicate));
}

/// A database an earlier build wrote has full envelopes and no index. Opening
/// it adds the index, and the limit then finds its rows without the others.
#[test]
fn an_existing_database_counts_without_reading_full_envelopes() {
    let dir = crate::test_unique::scratch_dir("clio-store-refused-push");
    let path = dir.join("store.db");
    {
        let store = SqliteStore::open(&path, local_kms()).expect("open");
        for n in 0..50 {
            store
                .dead_letter_open(&row("b", &format!("old-{n}"), CONTENT))
                .expect("older row");
        }
        store
            .with_conn(|conn| {
                conn.execute_batch(&format!("DROP INDEX {INDEX}"))
                    .am("drop index")
            })
            .expect("the shape an earlier build left");
    }
    let store = SqliteStore::open(&path, local_kms()).expect("reopen");
    let plan: Vec<String> = store
        .with_conn(|conn| {
            let mut explain = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {REFUSE_SQLITE}"))
                .am("prepare")?;
            let mut rows = explain.raw_query();
            let mut steps = Vec::new();
            while let Some(step) = rows.next().am("step")? {
                steps.push(step.get(3).am("detail")?);
            }
            Ok(steps)
        })
        .expect("plan");
    let reads: Vec<_> = plan
        .iter()
        .filter(|step| step.contains("sync_dead_letter"))
        .collect();
    assert!(
        reads.iter().any(|step| step.contains(INDEX)),
        "the count uses the index: {plan:?}"
    );
    assert!(
        reads.iter().all(|step| step.starts_with("SEARCH")),
        "no step scans the table: {plan:?}"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
