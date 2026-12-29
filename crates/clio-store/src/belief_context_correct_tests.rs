// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the audited belief-context correction on both
//! storage backends.
//!
//! ## Owns
//! - `SqliteStore::correct_belief_context` and its Postgres counterpart
//! - The same write for a context a peer sent
//!
//! ## Does not own
//! - Belief creation/append persistence (`sqlite_belief`, `postgres_belief`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::belief_store::{BeliefStore, ContextMerge, context_corrected_at};
use crate::content_read_errors::content_read_errors_tests::stores_without_the_key;
use crate::db_url::postgres_url_from_env;
use crate::dek::LocalDevKms;
use crate::migrate::{IntoAmError, now_iso8601};
use crate::postgres::PostgresStore;
use crate::postgres_belief::postgres_belief_context_tests::open_pg;
use crate::sqlite::SqliteStore;
use crate::sync_store::SyncStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::ErrorCode;
use std::sync::Arc;

fn assert_correction_detail(detail: &str) {
    let parsed: serde_json::Value = serde_json::from_str(detail).unwrap();
    assert_eq!(parsed["prior_context_present"], true);
    assert_eq!(parsed["prior_context_len"], "ctx-a".len());
    assert_eq!(parsed["context_len"], "ctx-a2".len());
    assert!(!detail.contains("ctx-a2"), "{detail}");
}

#[test]
fn sqlite_belief_context_correction() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let bank = unique("belief-correct");
    let a_id = unique("belief-correct-a");
    let b_id = unique("belief-correct-b");
    let a_subject = unique("belief-correct-subject-a");
    let b_subject = unique("belief-correct-subject-b");

    let mut a = mk_belief(&a_id, &bank, &a_subject);
    a.context = Some("ctx-a".into());
    store.create_belief(&a, "agent").unwrap();
    let mut b = mk_belief(&b_id, &bank, &b_subject);
    b.proposition = unique("belief-correct-proposition-b");
    b.context = Some("ctx-b".into());
    store.create_belief(&b, "agent").unwrap();

    store
        .correct_belief_context(&bank, &a_id, "ctx-a2", "operator fix", "agent")
        .unwrap();
    let corrected = store.get_belief(&bank, &a_id).unwrap().expect("belief");
    assert_eq!(corrected.context.as_deref(), Some("ctx-a2"));

    let detail: String = store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT detail_json FROM audit_events \
                 WHERE operation = 'correct' AND item_id = ?1 AND bank_id = ?2 \
                 ORDER BY created_at DESC LIMIT 1",
                rusqlite::params![a_id, bank],
                |r| r.get(0),
            )
            .am("test read")
        })
        .unwrap();
    assert_correction_detail(&detail);

    let cipher: String = store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT context_cipher FROM beliefs WHERE id = ?1 AND bank_id = ?2",
                rusqlite::params![a_id, bank],
                |r| r.get(0),
            )
            .am("test read")
        })
        .unwrap();
    store
        .test_execute(&format!(
            "UPDATE beliefs SET context_cipher = '{cipher}' WHERE id = '{b_id}'"
        ))
        .unwrap();
    let swapped = store.get_belief(&bank, &b_id).unwrap().expect("belief b");
    assert_eq!(swapped.context, None);
    assert_eq!(swapped.proposition, b.proposition);

    assert_eq!(
        store
            .correct_belief_context(&bank, &a_id, "", "reason", "agent")
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let unknown = unique("belief-correct-missing");
    let err = store
        .correct_belief_context(&bank, &unknown, "ctx", "reason", "agent")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.message, format!("belief `{unknown}` not found in bank"));
}

#[test]
fn postgres_belief_context_correction() {
    let (_guard, store, _kms) = open_pg();
    let bank = unique("belief-correct-pg");
    let a_id = unique("belief-correct-pg-a");
    let b_id = unique("belief-correct-pg-b");
    let a_subject = unique("belief-correct-pg-subject-a");
    let b_subject = unique("belief-correct-pg-subject-b");

    let mut a = mk_belief(&a_id, &bank, &a_subject);
    a.context = Some("ctx-a".into());
    store.create_belief(&a, "agent").unwrap();
    let mut b = mk_belief(&b_id, &bank, &b_subject);
    b.proposition = unique("belief-correct-pg-proposition-b");
    b.context = Some("ctx-b".into());
    store.create_belief(&b, "agent").unwrap();

    store
        .correct_belief_context(&bank, &a_id, "ctx-a2", "operator fix", "agent")
        .unwrap();
    let corrected = store.get_belief(&bank, &a_id).unwrap().expect("belief");
    assert_eq!(corrected.context.as_deref(), Some("ctx-a2"));

    let detail: String = store
        .with_client(|client| {
            client
                .query_one(
                    "SELECT detail_json FROM audit_events \
                     WHERE operation = 'correct' AND item_id = $1 AND bank_id = $2 \
                     ORDER BY created_at DESC LIMIT 1",
                    &[&a_id, &bank],
                )
                .am("test read")
        })
        .unwrap()
        .get(0);
    assert_correction_detail(&detail);

    let cipher: String = store
        .with_client(|client| {
            client
                .query_one(
                    "SELECT context_cipher FROM beliefs WHERE id = $1 AND bank_id = $2",
                    &[&a_id, &bank],
                )
                .am("test read")
        })
        .unwrap()
        .get(0);
    store
        .test_execute(&format!(
            "UPDATE beliefs SET context_cipher = '{cipher}' WHERE id = '{b_id}'"
        ))
        .unwrap();
    let swapped = store.get_belief(&bank, &b_id).unwrap().expect("belief b");
    assert_eq!(swapped.context, None);
    assert_eq!(swapped.proposition, b.proposition);

    assert_eq!(
        store
            .correct_belief_context(&bank, &a_id, "", "reason", "agent")
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let unknown = unique("belief-correct-pg-missing");
    let err = store
        .correct_belief_context(&bank, &unknown, "ctx", "reason", "agent")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.message, format!("belief `{unknown}` not found in bank"));
}

/// A context held since the creation second gives way to corrections made here in
/// that same second, each later than the last, and an earlier one from a peer
/// does not replace them.
fn corrections_in_one_second<S>(store: &S, correct: impl Fn(&str, &str, &str))
where
    S: BeliefStore + SyncStore,
{
    let (bank, id) = (unique("belief-second"), unique("belief-second-id"));
    let mut belief = mk_belief(&id, &bank, &unique("belief-second-subject"));
    belief.context = Some("first".into());
    belief.created_at = now_iso8601();
    BeliefStore::create_belief(store, &belief, "agent").unwrap();
    let read = || store.get_belief(&bank, &id).unwrap().expect("belief");
    let time = || context_corrected_at(read().context_as_of.as_deref(), &belief.created_at);
    assert_eq!(time(), None);

    correct(&bank, &id, "second");
    let second = time().expect("corrected");
    correct(&bank, &id, "third");
    let third = time().expect("corrected");
    assert!(third > second, "{third} {second}");

    let merge = |context, at| {
        let merged = store.belief_merge_context(&bank, &id, context, at, "sync-apply");
        (merged.unwrap(), read().context.unwrap(), time())
    };
    let kept = |merge, context: &str, at| (merge, context.to_owned(), Some(at));
    assert_eq!(
        merge("zzz", Some(second)),
        kept(ContextMerge::HeldStays, "third", third)
    );
    assert_eq!(
        merge("third", Some(third + 1_000)),
        kept(ContextMerge::Agreed, "third", third + 1_000)
    );
    assert_eq!(
        merge("zzz", Some(third + 1_000)),
        kept(ContextMerge::TieReplaced, "zzz", third + 1_000)
    );
}

#[test]
fn sqlite_context_corrections_in_one_second_keep_their_order() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    corrections_in_one_second(&store, |bank, id, context| {
        store
            .correct_belief_context(bank, id, context, "fix", "agent")
            .unwrap();
    });
}

#[test]
fn postgres_context_corrections_in_one_second_keep_their_order() {
    let (_guard, store, _kms) = open_pg();
    corrections_in_one_second(&store, |bank, id, context| {
        store
            .correct_belief_context(bank, id, context, "fix", "agent")
            .unwrap();
    });
}

#[test]
fn a_peer_context_does_not_replace_one_the_key_store_cannot_open() {
    let db = scratch_dir("carried-merge").join("clio.db");
    let held = SqliteStore::open(&db, Arc::new(LocalDevKms::new())).unwrap();
    let (bank, id) = (unique("carried-merge"), unique("carried-belief"));
    let mut belief = mk_belief(&id, &bank, &unique("carried-subject"));
    belief.context = Some("why".into());
    held.create_belief(&belief, "agent").unwrap();

    for (kms, _) in stores_without_the_key() {
        let other = SqliteStore::open(&db, kms).unwrap();
        let merged = other.belief_merge_context(&bank, &id, "peer", None, "sync-apply");
        assert_eq!(merged.unwrap_err().code, ErrorCode::Forbidden);
        let kept = held.get_belief(&bank, &id).unwrap().unwrap().context;
        assert_eq!(kept.as_deref(), Some("why"));
    }
}

#[test]
fn a_postgres_peer_context_does_not_replace_one_the_key_store_cannot_open() {
    let (_guard, held, _kms) = open_pg();
    let (bank, id) = (unique("pg-carried-merge"), unique("pg-carried-belief"));
    let mut belief = mk_belief(&id, &bank, &unique("pg-carried-subject"));
    belief.context = Some("why".into());
    held.create_belief(&belief, "agent").unwrap();

    for (kms, _) in stores_without_the_key() {
        let other = PostgresStore::open(&postgres_url_from_env(), kms).unwrap();
        let merged = other.belief_merge_context(&bank, &id, "peer", None, "sync-apply");
        assert_eq!(merged.unwrap_err().code, ErrorCode::Forbidden);
        let kept = held.get_belief(&bank, &id).unwrap().unwrap().context;
        assert_eq!(kept.as_deref(), Some("why"));
    }
}
