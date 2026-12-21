// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres erasure purge of the subject's beliefs and
//! task and failure records, the belief-bank fan-out, and the sync copies it
//! blanks, including a task id another subject shares.
//!
//! ## Owns
//! - Postgres regression coverage for `derived_purge` and the erasure fan-out
//!
//! ## Does not own
//! - The SQLite twin and the shared fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Skips only through the
//! shared Postgres gate when no database is reachable.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::db_url::postgres_url_from_env;
use crate::erase_test_support::{local_kms, persona_with_context, seed, spec, unique};
use crate::migrate::IntoAmError;
use crate::persona_store::PersonaStore;
use crate::pg_lock::lock_pg_test;
use crate::postgres::PostgresStore;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow, SyncStore};

const NEEDLE: &str = "pg-erased-secret-text";

fn pg() -> Option<PostgresStore> {
    let url = postgres_url_from_env();
    match PostgresStore::open(url.as_str(), local_kms()) {
        Ok(store) => Some(store),
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("erasure record purge", &err);
            None
        }
    }
}

fn count(store: &PostgresStore, sql: &str, value: &str) -> i64 {
    store
        .with_client(|client| {
            client
                .query_one(sql, &[&value])
                .am("test count")
                .map(|row| row.get::<_, i64>(0))
        })
        .expect("count")
}

fn journal(bank: &str, mutation: &str, kind: &str, id: &str) -> SyncJournalRow {
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: mutation.into(),
        bank_id: bank.into(),
        entity_kind: kind.into(),
        entity_id: id.into(),
        op: "upsert".into(),
        transaction_time: "2026-06-02T00:00:00Z".into(),
        device_id: "dev-1".into(),
        content_hash: "hash".into(),
        content_sealed: Some(format!("sealed-{NEEDLE}")),
        client_encrypted: false,
        admission_receipt: None,
        created_at: "2026-06-02T00:00:00Z".into(),
    }
}

fn dead_letter(
    bank: &str,
    mutation: &str,
    kind: &str,
    data: &serde_json::Value,
) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: mutation.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "never applied".into(),
        envelope_json: serde_json::json!({
            "entity_kind": kind,
            "entity_id": "handle",
            "content": {"mode": "plain", "data": data},
        })
        .to_string(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
    }
}

fn envelope(store: &PostgresStore, bank: &str, mutation: &str) -> String {
    store
        .dead_letter_list(bank, DeadLetterStatus::Open, 50)
        .expect("dead letters")
        .into_iter()
        .find(|r| r.sync_mutation_id == mutation)
        .map(|r| r.envelope_json)
        .expect("dead letter row survives")
}

fn payload(store: &PostgresStore, bank: &str, mutation: &str) -> Option<String> {
    store
        .journal_get(bank, mutation)
        .expect("journal get")
        .expect("journal row survives")
        .content_sealed
}

fn task_record(
    store: &PostgresStore,
    id: &str,
    bank: &str,
    item: &str,
    subject: &str,
    version: i64,
) {
    store
        .with_client(|client| {
            client
                .execute(
                    "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
                       status, definition_cipher, steps_cipher, admission_score, created_at)
                     VALUES ($1, $2, $3, 'task-shared', $4, $5, 'open', 'c', 'c', 0.5, 't0')",
                    &[&id, &bank, &item, &subject, &(version as i32)],
                )
                .am("task record")
        })
        .expect("task record");
}

#[test]
fn postgres_erasure_purges_beliefs_records_and_sync_copies_but_not_belief_bank_persona() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-rec-bank");
    let belief_bank = unique("pg-rec-belief-bank");
    let elsewhere = unique("pg-rec-elsewhere");
    let subject = unique("pg-rec-subj");
    let (item, _) = seed(&store, &bank, &subject);
    let belief = unique("pg-rec-bel");
    store
        .create_belief(&mk_belief(&belief, &belief_bank, &subject), "agent")
        .expect("belief");
    store
        .put_stable_entry(&persona_with_context(&belief_bank), "tester")
        .expect("persona");
    task_record(&store, &unique("pg-rec-tr"), &bank, &item, &subject, 1);
    let item_mutation = unique("pg-rec-m");
    store
        .journal_append(&journal(&bank, &item_mutation, "item", &item))
        .expect("journal");
    let refused = unique("pg-rec-d");
    let body = serde_json::json!({"subject_id": subject, "gist": NEEDLE});
    store
        .dead_letter_open(&dead_letter(&elsewhere, &refused, "item", &body))
        .expect("dead letter");

    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-rec-req")))
        .expect("erase");

    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*)::bigint FROM beliefs WHERE subject_id = $1",
            &subject
        ),
        0
    );
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*)::bigint FROM task_records WHERE subject_id = $1",
            &subject
        ),
        0
    );
    let persona = "SELECT COUNT(*)::bigint FROM persona_stable_entries
                   WHERE bank_id = $1 AND context_cipher IS NOT NULL";
    assert_eq!(
        count(&store, persona, &belief_bank),
        1,
        "the belief-only bank keeps its persona context"
    );
    assert_eq!(
        payload(&store, &bank, &item_mutation).as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
    assert_eq!(
        envelope(&store, &elsewhere, &refused),
        crate::ERASED_SYNC_PAYLOAD
    );
}

#[test]
fn postgres_a_task_id_another_subject_shares_keeps_that_subjects_copies() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-share-bank");
    let erased = unique("pg-share-erased");
    let other = unique("pg-share-other");
    let (erased_item, _) = seed(&store, &bank, &erased);
    let (other_item, _) = seed(&store, &bank, &other);
    task_record(
        &store,
        &unique("pg-share-tr"),
        &bank,
        &erased_item,
        &erased,
        1,
    );
    task_record(
        &store,
        &unique("pg-share-tr"),
        &bank,
        &other_item,
        &other,
        2,
    );
    let other_mutation = unique("pg-share-m");
    store
        .journal_append(&journal(&bank, &other_mutation, "task", "task-shared"))
        .expect("journal");
    let other_dead = unique("pg-share-d");
    let body = serde_json::json!({"item": {"subject_id": other, "gist": NEEDLE}, "task": {}});
    store
        .dead_letter_open(&dead_letter(&bank, &other_dead, "task", &body))
        .expect("dead letter");

    store
        .erase_subject(&spec(&bank, &erased, &unique("pg-share-req")))
        .expect("erase");

    assert!(payload(&store, &bank, &other_mutation).is_some_and(|p| p.contains(NEEDLE)));
    assert!(envelope(&store, &bank, &other_dead).contains(NEEDLE));
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*)::bigint FROM task_records WHERE subject_id = $1",
            &other
        ),
        1
    );
}

#[test]
fn postgres_erasure_blanks_a_dead_letter_that_is_the_subjects_only_copy() {
    let _guard = lock_pg_test();
    let Some(store) = pg() else { return };
    let bank = unique("pg-dl-bank");
    let other_bank = unique("pg-dl-other-bank");
    let subject = unique("pg-dl-subj");
    let other_subject = unique("pg-dl-subj-other");
    let (item_m, task_m, kept_m) = (unique("pg-dl-m"), unique("pg-dl-m"), unique("pg-dl-m"));
    let item = serde_json::json!({"subject_id": subject, "gist": NEEDLE});
    let task = serde_json::json!({"item": {"subject_id": subject, "gist": NEEDLE}});
    let kept = serde_json::json!({"subject_id": other_subject, "gist": NEEDLE});
    for (b, m, kind, data) in [
        (&bank, &item_m, "item", &item),
        (&other_bank, &task_m, "task", &task),
        (&bank, &kept_m, "item", &kept),
    ] {
        store
            .dead_letter_open(&dead_letter(b, m, kind, data))
            .expect("dead letter");
    }

    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-dl-req")))
        .expect("a subject held only in dead letters is erasable, not NotFound");

    assert_eq!(envelope(&store, &bank, &item_m), crate::ERASED_SYNC_PAYLOAD);
    assert_eq!(
        envelope(&store, &other_bank, &task_m),
        crate::ERASED_SYNC_PAYLOAD
    );
    assert!(envelope(&store, &bank, &kept_m).contains(NEEDLE));
    assert!(store.subject_is_shredded(&subject).expect("probe"));
}
