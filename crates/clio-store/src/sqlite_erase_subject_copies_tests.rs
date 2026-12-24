// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a SQLite subject erasure reaches every subject-owned
//! copy outside the item rows: the subject's beliefs and their confidence
//! history, and the sync journal and dead-letter copies of every erased record
//! kind (item, belief, task, failure, association edge).
//!
//! ## Owns
//! - The belief purge and belief-bank fan-out assertions
//! - The all-kinds sync-copy purge assertions
//!
//! ## Does not own
//! - The triple and persona sync-copy purges (`sqlite_erase_triples_tests`,
//!   `sqlite_erase_purge_tests`)
//! - Shared erasure fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{local_kms, on_shared_slot, seed, spec, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow, SyncStore};
use rusqlite::params;

const NEEDLE: &str = "erased-secret-text";

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).expect("sqlite")
}

fn count(s: &SqliteStore, sql: &str, value: &str) -> i64 {
    s.with_conn(|conn| {
        conn.query_row(sql, params![value], |r| r.get(0))
            .am("test count")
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
        copy_owner: None,
    }
}

fn dead_letter(
    bank: &str,
    mutation: &str,
    kind: &str,
    id: &str,
    data: &serde_json::Value,
) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: mutation.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "never applied".into(),
        envelope_json: serde_json::json!({
            "entity_kind": kind,
            "entity_id": id,
            "op": "upsert",
            "content": {"mode": "plain", "data": data},
        })
        .to_string(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    }
}

fn payload(s: &SqliteStore, bank: &str, mutation: &str) -> Option<String> {
    s.journal_get(bank, mutation)
        .expect("journal get")
        .expect("journal row survives")
        .content_sealed
}

fn envelope(s: &SqliteStore, bank: &str, mutation: &str) -> String {
    s.dead_letter_list(bank, DeadLetterStatus::Open, 50)
        .expect("dead letters")
        .into_iter()
        .find(|r| r.sync_mutation_id == mutation)
        .map(|r| r.envelope_json)
        .expect("dead letter row survives")
}

#[test]
fn erasure_deletes_the_subjects_beliefs_and_history_in_every_bank() {
    let s = store();
    let bank = unique("bank");
    let belief_bank = unique("bank-beliefs-only");
    let subject = unique("subj");
    let other_subject = unique("subj-other");
    let here = unique("bel");
    let there = unique("bel");
    let kept = unique("bel");
    s.test_execute(&on_shared_slot(&[&bank, &belief_bank], &subject))
        .expect("shared slot");
    s.create_belief(&mk_belief(&here, &bank, &subject), "agent")
        .expect("belief");
    s.create_belief(&mk_belief(&there, &belief_bank, &subject), "agent")
        .expect("belief in a bank with no items");
    let mut other = mk_belief(&kept, &bank, &other_subject);
    other.proposition = "Another subject's view".into();
    s.create_belief(&other, "agent").expect("other belief");
    assert!(
        s.erase_bank_set(&bank, &subject)
            .expect("bank set")
            .contains(&belief_bank),
        "the fan-out names the bank that holds only the subject's beliefs"
    );

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");

    let by_subject = "SELECT COUNT(*) FROM beliefs WHERE subject_id = ?1";
    assert_eq!(
        count(&s, by_subject, &subject),
        0,
        "no belief row (plaintext proposition_key) remains"
    );
    let history = "SELECT COUNT(*) FROM belief_confidence_entries WHERE belief_id = ?1";
    assert_eq!(count(&s, history, &here), 0);
    assert_eq!(count(&s, history, &there), 0);
    assert_eq!(
        count(&s, by_subject, &other_subject),
        1,
        "another subject's belief stays"
    );
    assert_eq!(count(&s, history, &kept), 1);
}

#[test]
#[allow(clippy::too_many_lines)]
fn erasure_blanks_the_sync_copies_of_every_erased_record_kind() {
    let s = store();
    let bank = unique("bank");
    let subject = unique("subj");
    let (item, _) = seed(&s, &bank, &subject);
    let edge: String = s
        .with_conn(|conn| {
            conn.query_row(
                "SELECT id FROM assoc_edges WHERE bank_id = ?1 AND source_id = ?2",
                params![bank, item],
                |r| r.get(0),
            )
            .am("edge id")
        })
        .expect("edge");
    let belief = unique("bel");
    s.create_belief(&mk_belief(&belief, &bank, &subject), "agent")
        .expect("belief");
    s.with_conn(|conn| {
        conn.execute(
            "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
               status, definition_cipher, steps_cipher, admission_score, created_at)
             VALUES ('tr-1', ?1, ?2, 'task-T', ?3, 1, 'open', 'c', 'c', 0.5, 't0')",
            params![bank, item, subject],
        )
        .am("task record")?;
        conn.execute(
            "INSERT INTO failure_records (id, bank_id, item_id, task_id, subject_id, attempt_n,
               what_failed_cipher, lesson_cipher, lesson_tokens, admission_score,
               epistemic_kind, created_at)
             VALUES ('fail-F', ?1, ?2, 'task-T', ?3, 1, 'c', 'c', 1, 0.5, 'belief', 't0')",
            params![bank, item, subject],
        )
        .am("failure record")
    })
    .expect("records");

    let erased = [
        ("m-item", "item", item.as_str()),
        ("m-belief", "belief", belief.as_str()),
        ("m-task", "task", "task-T"),
        ("m-failure", "failure", "fail-F"),
        ("m-edge", "assoc_edge", edge.as_str()),
    ];
    for (mutation, kind, id) in erased {
        s.journal_append(&journal(&bank, mutation, kind, id))
            .expect("journal");
    }
    s.journal_append(&journal(&bank, "m-keep", "item", "item-of-someone-else"))
        .expect("journal");
    let nested = serde_json::json!({"item": {"subject_id": subject, "gist": NEEDLE}, "task": {}});
    s.dead_letter_open(&dead_letter(&bank, "d-task", "task", "handle-1", &nested))
        .expect("dead letter");
    let belief_body =
        serde_json::json!({"id": belief, "subject_id": subject, "proposition": NEEDLE});
    s.dead_letter_open(&dead_letter(
        &bank,
        "d-belief",
        "belief",
        &belief,
        &belief_body,
    ))
    .expect("dead letter");
    let edge_body = serde_json::json!({"id": "handle-edge", "source_id": item, "target_id": "x", "relationship": NEEDLE});
    s.dead_letter_open(&dead_letter(
        &bank,
        "d-edge",
        "assoc_edge",
        "handle-2",
        &edge_body,
    ))
    .expect("dead letter");
    let keep_body = serde_json::json!({"subject_id": "someone-else", "proposition": NEEDLE});
    s.dead_letter_open(&dead_letter(
        &bank,
        "d-keep",
        "belief",
        "bel-other",
        &keep_body,
    ))
    .expect("dead letter");

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");

    for (mutation, kind, _) in erased {
        assert_eq!(
            payload(&s, &bank, mutation).as_deref(),
            Some(crate::ERASED_SYNC_PAYLOAD),
            "{kind} journal copy is blanked"
        );
    }
    for mutation in ["d-task", "d-belief", "d-edge"] {
        assert_eq!(
            envelope(&s, &bank, mutation),
            crate::ERASED_SYNC_PAYLOAD,
            "{mutation} dead-letter copy is blanked"
        );
    }
    assert!(
        payload(&s, &bank, "m-keep").is_some(),
        "another record's journal row stays"
    );
    assert!(
        envelope(&s, &bank, "d-keep").contains(NEEDLE),
        "another subject's dead letter stays"
    );
}

fn task_record(s: &SqliteStore, id: &str, bank: &str, item: &str, subject: &str, version: i64) {
    s.with_conn(|conn| {
        conn.execute(
            "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
               status, definition_cipher, steps_cipher, admission_score, created_at)
             VALUES (?1, ?2, ?3, 'task-shared', ?4, ?5, 'open', 'c', 'c', 0.5, 't0')",
            params![id, bank, item, subject, version],
        )
        .am("task record")
    })
    .expect("task record");
}

#[test]
fn erasure_deletes_the_subjects_task_and_failure_records() {
    let s = store();
    let bank = unique("bank");
    let subject = unique("subj");
    let (item, _) = seed(&s, &bank, &subject);
    task_record(&s, "tr-own", &bank, &item, &subject, 1);
    s.with_conn(|conn| {
        conn.execute(
            "INSERT INTO failure_records (id, bank_id, item_id, task_id, subject_id, attempt_n,
               what_failed_cipher, lesson_cipher, lesson_tokens, admission_score,
               epistemic_kind, created_at)
             VALUES ('fail-own', ?1, ?2, 'task-shared', ?3, 1, 'c', 'c', 1, 0.5, 'belief', 't0')",
            params![bank, item, subject],
        )
        .am("failure record")
    })
    .expect("failure record");

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");

    let tasks = "SELECT COUNT(*) FROM task_records WHERE subject_id = ?1";
    let failures = "SELECT COUNT(*) FROM failure_records WHERE subject_id = ?1";
    assert_eq!(
        count(&s, tasks, &subject),
        0,
        "no task record metadata remains"
    );
    assert_eq!(
        count(&s, failures, &subject),
        0,
        "no failure record metadata remains"
    );
}

#[test]
fn a_task_id_another_subject_shares_keeps_that_subjects_sync_copies() {
    let s = store();
    let bank = unique("bank");
    let erased = unique("subj-erased");
    let other = unique("subj-other");
    let (erased_item, _) = seed(&s, &bank, &erased);
    let (other_item, _) = seed(&s, &bank, &other);
    task_record(&s, "tr-erased", &bank, &erased_item, &erased, 1);
    task_record(&s, "tr-other", &bank, &other_item, &other, 2);
    s.journal_append(&journal(&bank, "m-other", "task", "task-shared"))
        .expect("journal");
    let others = serde_json::json!({"item": {"subject_id": other, "gist": NEEDLE}, "task": {}});
    s.dead_letter_open(&dead_letter(
        &bank,
        "d-other",
        "task",
        "task-shared",
        &others,
    ))
    .expect("dead letter");
    let own = serde_json::json!({"item": {"subject_id": erased, "gist": NEEDLE}, "task": {}});
    s.dead_letter_open(&dead_letter(&bank, "d-own", "task", "task-shared", &own))
        .expect("dead letter");

    s.erase_subject(&spec(&bank, &erased, &unique("req")))
        .expect("erase");

    assert!(
        payload(&s, &bank, "m-other").is_some_and(|p| p.contains(NEEDLE)),
        "another subject's task journal copy stays"
    );
    assert!(
        envelope(&s, &bank, "d-other").contains(NEEDLE),
        "another subject's task dead letter stays"
    );
    assert_eq!(
        envelope(&s, &bank, "d-own"),
        crate::ERASED_SYNC_PAYLOAD,
        "the erased subject's own copy is matched by its owner"
    );
    let others_rows = "SELECT COUNT(*) FROM task_records WHERE subject_id = ?1";
    assert_eq!(
        count(&s, others_rows, &other),
        1,
        "another subject's task record stays"
    );
}

#[test]
fn a_dead_letter_in_a_bank_outside_the_erase_set_is_blanked() {
    let s = store();
    let bank = unique("bank");
    let elsewhere = unique("bank-elsewhere");
    let subject = unique("subj");
    s.test_execute(&on_shared_slot(&[&bank], &subject))
        .expect("shared slot");
    seed(&s, &bank, &subject);
    let body = serde_json::json!({"id": "refused", "subject_id": subject, "gist": NEEDLE});
    s.dead_letter_open(&dead_letter(
        &elsewhere,
        "d-elsewhere",
        "item",
        "refused",
        &body,
    ))
    .expect("dead letter");
    let unrelated = serde_json::json!({"id": "kept", "subject_id": "someone-else", "gist": NEEDLE});
    s.dead_letter_open(&dead_letter(
        &elsewhere, "d-kept", "item", "kept", &unrelated,
    ))
    .expect("dead letter");

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");

    assert_eq!(
        envelope(&s, &elsewhere, "d-elsewhere"),
        crate::ERASED_SYNC_PAYLOAD
    );
    assert!(envelope(&s, &elsewhere, "d-kept").contains(NEEDLE));
}

#[test]
fn erasure_blanks_a_dead_letter_that_is_the_subjects_only_copy() {
    let s = store();
    let bank = unique("bank");
    let other_bank = unique("bank-dead-letter-only");
    let subject = unique("subj");
    let other_subject = unique("subj-other");
    let (item_m, task_m, kept_m) = (unique("m"), unique("m"), unique("m"));
    let item = serde_json::json!({"subject_id": subject, "gist": NEEDLE});
    let task = serde_json::json!({"item": {"subject_id": subject, "gist": NEEDLE}});
    let kept = serde_json::json!({"subject_id": other_subject, "gist": NEEDLE});
    for (b, m, kind, data) in [
        (&bank, &item_m, "item", &item),
        (&other_bank, &task_m, "task", &task),
        (&bank, &kept_m, "item", &kept),
    ] {
        s.dead_letter_open(&dead_letter(b, m, kind, &unique("id"), data))
            .expect("dead letter");
    }

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("a subject held only in dead letters is erasable, not NotFound");

    assert_eq!(envelope(&s, &bank, &item_m), crate::ERASED_SYNC_PAYLOAD);
    assert_eq!(
        envelope(&s, &other_bank, &task_m),
        crate::ERASED_SYNC_PAYLOAD
    );
    assert!(envelope(&s, &bank, &kept_m).contains(NEEDLE));
    assert!(
        s.subject_is_shredded(&bank, &subject).expect("probe"),
        "later writes of the subject are refused"
    );
}
