// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the `SyncStore` impl surface through the trait: every
//! read answers empty on a fresh bank, and the journal, cursor, conflict,
//! dead-letter and persona writes read back through the same impl. The surface
//! check is shared with the Postgres impl (`postgres_sync_surface_tests`).
//!
//! ## Owns
//! - The shared `SyncStore` surface check and its SQLite run
//!
//! ## Does not own
//! - The SQL bodies' own coverage (`sqlite_sync_state_tests`,
//!   `sync_store_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::sqlite::sqlite_history_tests::store;
use crate::sync_store::{
    DeadLetterStatus, SyncConflictRow, SyncDeadLetterRow, SyncJournalRow, SyncStore,
};
use clio_types::{PersonaPreference, PersonaStableEntry};

/// Every `SyncStore` read answers empty on the fresh `bank`, and the journal,
/// cursor, conflict and dead-letter writes read back through the same impl.
pub(crate) fn sync_surface_reads_back<S: SyncStore>(s: &S, bank: &str) {
    let mid = format!("{bank}-m1");
    reads_empty(s, bank, &mid);
    journal_and_cursor_read_back(s, bank, &mid);
    conflict_and_dead_letter_read_back(s, bank, &mid);
    persona_read_back(s, bank);
}

/// The persona apply writes read back.
fn persona_read_back<S: SyncStore>(s: &S, bank: &str) {
    let stable = PersonaStableEntry {
        bank_id: bank.into(),
        key: "tone".into(),
        value: "terse".into(),
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: None,
        admission_score: 0.5,
        as_of: "2026-01-01".into(),
        valid_until: None,
    };
    s.persona_stable_put(&stable, "surface")
        .expect("stable put");
    assert!(
        s.persona_stable_current(bank, "tone")
            .expect("stable")
            .is_some()
    );
    let preference = PersonaPreference {
        bank_id: bank.into(),
        key: "brevity".into(),
        value: 0.4,
        trend: 0.1,
        confidence: None,
        source: "inferred".into(),
        source_ref: None,
        context: None,
        admission_score: 0.5,
        as_of: "2026-01-01".into(),
    };
    s.persona_preference_put(&preference, "surface")
        .expect("preference put");
    assert!(
        s.persona_preference_current(bank, "brevity")
            .expect("preference")
            .is_some()
    );
}

/// Every read answers empty on the fresh `bank`.
fn reads_empty<S: SyncStore>(s: &S, bank: &str, mid: &str) {
    let none = |v: usize| assert_eq!(v, 0, "a fresh bank holds no rows");
    none(s.feed_items(bank, "", 10).expect("items").len());
    none(s.feed_assoc(bank, "", 10).expect("assoc").len());
    none(s.feed_triples(bank, "", 10).expect("triples").len());
    none(s.feed_persona_stable(bank, "", 10).expect("stable").len());
    none(
        s.feed_persona_preferences(bank, "", 10)
            .expect("prefs")
            .len(),
    );
    none(s.feed_beliefs(bank, "", 10).expect("beliefs").len());
    none(s.feed_tasks(bank, "", 10).expect("tasks").len());
    none(s.feed_failures(bank, "", 10).expect("failures").len());
    assert!(
        s.persona_stable_current(bank, "tone")
            .expect("stable")
            .is_none()
    );
    assert!(
        s.persona_preference_current(bank, "tone")
            .expect("pref")
            .is_none()
    );
    assert!(s.belief_get(bank, "belief-x").expect("belief").is_none());
    assert!(
        s.belief_correct_context(bank, "belief-x", "ctx", "fixture", "actor")
            .is_err(),
        "a belief that does not exist has no context to correct"
    );
    assert!(s.task_current(bank, "task-x").expect("task").is_none());
    assert!(
        s.failure_by_attempt(bank, "task-x", 1)
            .expect("failure")
            .is_none()
    );
    assert!(
        !s.subject_is_shredded(bank, &format!("{bank}-subj"))
            .expect("shredded")
    );
    assert!(!s.persona_context_erased(bank).expect("erased"));
    assert!(
        !s.journal_apply_guard_hit(bank, "item", "i", "upsert", "h")
            .expect("guard")
    );
    assert!(s.journal_get(bank, mid).expect("get").is_none());
    assert_eq!(s.journal_max_seq(bank).expect("max seq"), 0);
}

/// The journal and cursor writes read back.
fn journal_and_cursor_read_back<S: SyncStore>(s: &S, bank: &str, mid: &str) {
    s.journal_append(&SyncJournalRow {
        seq: 0,
        sync_mutation_id: mid.into(),
        bank_id: bank.into(),
        entity_kind: "item".into(),
        entity_id: "i".into(),
        op: "upsert".into(),
        transaction_time: "2026-01-01T00:00:00Z".into(),
        device_id: "dev-a".into(),
        content_hash: "h".into(),
        content_sealed: None,
        client_encrypted: false,
        admission_receipt: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        copy_owner: None,
    })
    .expect("append");
    assert!(s.journal_get(bank, mid).expect("get").is_some());
    assert_eq!(
        s.journal_page_since(bank, 0, 10, usize::MAX)
            .expect("page")
            .len(),
        1
    );
    assert_eq!(s.journal_max_seq(bank).expect("max seq"), 1);

    assert!(s.cursor_get(bank, "peer").expect("cursor").is_none());
    s.cursor_set(bank, "peer", "tok").expect("cursor set");
    assert_eq!(
        s.cursor_get(bank, "peer").expect("cursor").as_deref(),
        Some("tok")
    );
}

/// The conflict and dead-letter writes read back.
fn conflict_and_dead_letter_read_back<S: SyncStore>(s: &S, bank: &str, mid: &str) {
    s.conflict_insert(&SyncConflictRow {
        bank_id: bank.into(),
        entity_kind: "item".into(),
        entity_id: "i".into(),
        winner_mutation_id: mid.into(),
        loser_mutation_id: format!("{mid}-lost"),
        winner_transaction_time: "2026-01-01T00:00:01Z".into(),
        loser_transaction_time: "2026-01-01T00:00:00Z".into(),
        winner_device_id: "dev-a".into(),
        loser_device_id: "dev-b".into(),
        created_at: "2026-01-01T00:00:02Z".into(),
    })
    .expect("conflict");
    assert_eq!(s.conflict_list(bank, 10).expect("conflicts").len(), 1);
    assert_eq!(s.conflict_count(bank).expect("conflict count"), 1);

    s.dead_letter_open(&SyncDeadLetterRow {
        sync_mutation_id: mid.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "fixture".into(),
        envelope_json: "{}".into(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-01-01T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    })
    .expect("dead letter");
    assert_eq!(
        s.dead_letter_status(bank, mid).expect("status"),
        Some(DeadLetterStatus::Open)
    );
    assert_eq!(s.dead_letter_open_banks(mid).expect("probe"), [bank]);
    assert_eq!(
        s.dead_letter_list(bank, DeadLetterStatus::Open, 10)
            .expect("list")
            .len(),
        1
    );
    assert_eq!(
        s.dead_letter_count(bank, DeadLetterStatus::Open)
            .expect("count"),
        1
    );
    assert!(
        s.dead_letter_ack_skip(bank, mid, "2026-01-02T00:00:00Z")
            .expect("ack")
    );
    assert_eq!(s.dead_letter_open_banks(mid).expect("probe"), [""; 0]);
}

#[test]
fn sqlite_sync_surface_reads_back() {
    let s = store();
    sync_surface_reads_back(&s, "b-surface");
    // The proposition lookup reads the lexical blind index, whose key the
    // shared Postgres database ties to another test's key store, so it runs
    // here only.
    assert!(
        s.belief_by_proposition("b-surface", "prop-x")
            .expect("belief")
            .is_none()
    );
}
