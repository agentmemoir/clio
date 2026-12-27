// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a subject erasure deletes the subject's beliefs and
//! their confidence history, and that an `append_confidence` that comes later or
//! waits for the erasure is refused and writes no confidence entry.
//!
//! ## Owns
//! - SQLite + Postgres regression coverage for the belief append path after
//!   erasure
//!
//! ## Does not own
//! - The append transaction body and its erasure guard (`belief_tx`)
//! - The belief fixtures (`belief_store_belief_tests`) and erasure fixtures
//!   (`erase_test_support`)
//!
//! ## Boundary
//!
//! Changes to the belief append erasure contract should normally update tests
//! here. Changes to fixture shape should require the owning fixture module.
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::db_url::postgres_url_from_env;
use crate::erase_test_support::{local_kms, spec, unique};
use crate::erased_row_guard::erased_row_guard_race_tests::at_one_time;
use crate::migrate::IntoAmError;
use crate::pg_lock::lock_pg_test;
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::sqlite::SqliteStore;
use clio_types::{ConfidenceEntry, ErrorCode, SourceType};
use std::sync::Arc;

fn append_entry() -> ConfidenceEntry {
    ConfidenceEntry::new("2026-07-14", 0.65, "turn_340", SourceType::AgentInferred).expect("entry")
}

fn sqlite_entry_count(store: &SqliteStore, belief_id: &str) -> i64 {
    store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM belief_confidence_entries WHERE belief_id = ?1",
                rusqlite::params![belief_id],
                |row| row.get(0),
            )
            .am("count confidence entries")
        })
        .unwrap()
}

fn pg_entry_count(store: &PostgresStore, belief_id: &str) -> i64 {
    store
        .with_client(|client| {
            client
                .query_one(
                    "SELECT COUNT(*) FROM belief_confidence_entries WHERE belief_id = $1",
                    &[&belief_id],
                )
                .am("count confidence entries")
                .map(|row| row.get::<_, i64>(0))
        })
        .unwrap()
}

#[test]
fn sqlite_append_confidence_for_erased_subject_is_refused_without_entry() {
    let kms = local_kms();
    let store = SqliteStore::open_in_memory(Arc::clone(&kms)).unwrap();
    let bank = unique("bel-erase-bank");
    let subject = unique("bel-erase-subject");
    let belief_id = unique("bel-erase");
    store
        .create_belief(&mk_belief(&belief_id, &bank, &subject), "agent")
        .unwrap();
    store
        .append_confidence(&bank, &belief_id, &append_entry(), "agent")
        .unwrap();
    assert_eq!(
        sqlite_entry_count(&store, &belief_id),
        2,
        "a live belief takes the entry"
    );
    store
        .erase_subject(&spec(&bank, &subject, &unique("bel-erase-request")))
        .unwrap();
    assert_eq!(
        sqlite_entry_count(&store, &belief_id),
        0,
        "the erasure deletes the belief's confidence history"
    );
    assert!(
        store.get_belief(&bank, &belief_id).unwrap().is_none(),
        "the erasure deletes the belief"
    );

    let err = store
        .append_confidence(&bank, &belief_id, &append_entry(), "agent")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err}");
    assert_eq!(
        sqlite_entry_count(&store, &belief_id),
        0,
        "a refused append adds no confidence entry"
    );
}

#[test]
fn postgres_append_confidence_for_erased_subject_is_refused_without_entry() {
    let _guard = lock_pg_test();
    let url = postgres_url_from_env();
    let kms = local_kms();
    let store = match PostgresStore::open(url.as_str(), Arc::clone(&kms)) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("belief append erasure guard", &err);
            return;
        }
    };
    let bank = unique("pg-bel-erase-bank");
    let subject = unique("pg-bel-erase-subject");
    let belief_id = unique("pg-bel-erase");
    store
        .create_belief(&mk_belief(&belief_id, &bank, &subject), "agent")
        .unwrap();
    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-bel-erase-request")))
        .unwrap();
    assert_eq!(
        pg_entry_count(&store, &belief_id),
        0,
        "the erasure deletes the belief's confidence history"
    );
    assert!(
        store.get_belief(&bank, &belief_id).unwrap().is_none(),
        "the erasure deletes the belief"
    );

    let err = store
        .append_confidence(&bank, &belief_id, &append_entry(), "agent")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err}");
    assert_eq!(
        pg_entry_count(&store, &belief_id),
        0,
        "a refused append adds no confidence entry"
    );
    store
        .test_execute(&format!(
            "DELETE FROM belief_confidence_entries WHERE belief_id = '{belief_id}'; \
             DELETE FROM beliefs WHERE bank_id = '{bank}'; \
             DELETE FROM subject_keys WHERE subject_id = '{subject}'; \
             DELETE FROM compliance_tombstones WHERE bank_id = '{bank}';"
        ))
        .unwrap();
}

#[test]
fn postgres_append_confidence_that_waits_for_an_erasure_is_refused_as_erased() {
    let _guard = lock_pg_test();
    let url = postgres_url_from_env();
    let kms = local_kms();
    let writer = match PostgresStore::open(url.as_str(), Arc::clone(&kms)) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("belief append during an erasure", &err);
            return;
        }
    };
    let erasing = PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap();
    let bank = unique("pg-bel-wait-bank");
    let subject = unique("pg-bel-wait-subject");
    let belief_id = unique("pg-bel-wait");
    writer
        .create_belief(&mk_belief(&belief_id, &bank, &subject), "agent")
        .unwrap();
    let request = unique("pg-bel-wait-request");

    // The append reads the belief while the erasure still waits for its lock.
    let (erased, appended) = at_one_time(
        |tx: &mut postgres::Transaction<'_>| lock_subject_write_tx(tx, &subject).unwrap(),
        || erasing.erase_subject(&spec(&bank, &subject, &request)),
        || writer.append_confidence(&bank, &belief_id, &append_entry(), "agent"),
    );

    erased.unwrap();
    let err = appended.unwrap_err();
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{err}");
    assert_eq!(pg_entry_count(&writer, &belief_id), 0);
}
