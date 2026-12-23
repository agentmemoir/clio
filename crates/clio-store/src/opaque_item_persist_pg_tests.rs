// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the Postgres opaque item upsert.
//!
//! ## Owns
//! - Postgres coverage of the accepted, replaced, and refused opaque writes
//!
//! ## Does not own
//! - Opaque row persistence (`opaque_item_persist`)
//! - The SQLite cases (`opaque_item_persist_tests`)
//!
//! ## Boundary
//!
//! Changes to Postgres opaque write behavior should normally require changes
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::BatchStore;
use crate::compliance_store::ComplianceStore;
use crate::db_url::postgres_url_from_env;
use crate::erase_test_support::{local_kms, memory_item, opaque_write, spec, unique};
use crate::pg_lock::lock_pg_test;
use crate::postgres::PostgresStore;
use crate::store::Store;
use clio_types::{AmError, ErrorCode};

fn open() -> PostgresStore {
    PostgresStore::open(postgres_url_from_env().as_str(), local_kms()).unwrap()
}

fn write(
    store: &PostgresStore,
    bank: &str,
    id: &str,
    subject: &str,
    body: &str,
) -> Result<(), AmError> {
    store.apply_batch(&[opaque_write(bank, id, subject, body)])
}

fn stored(store: &PostgresStore, bank: &str, id: &str) -> Option<String> {
    store.inspect_content_ciphertext(bank, id).unwrap()
}

#[test]
fn postgres_an_opaque_write_stores_and_replaces_the_body_as_given() {
    let _guard = lock_pg_test();
    let store = open();
    let (bank, subject) = (unique("opaque-pg-bank"), unique("opaque-pg-subject"));
    let id = unique("opaque-pg-item");
    for body in ["first body", "second body"] {
        write(&store, &bank, &id, &subject, body).unwrap();
        assert_eq!(stored(&store, &bank, &id).as_deref(), Some(body));
    }
    // The row stays with its bank: another bank cannot take the id over.
    let other = unique("opaque-pg-other");
    write(&store, &other, &id, &subject, "third body").unwrap_err();
    assert_eq!(stored(&store, &bank, &id).as_deref(), Some("second body"));
    assert_eq!(stored(&store, &other, &id), None);
}

#[test]
fn postgres_an_opaque_write_for_an_erased_or_unerasable_subject_is_refused() {
    let _guard = lock_pg_test();
    let store = open();
    let (bank, subject) = (unique("opaque-pg-gone"), unique("opaque-pg-gone-subject"));
    let seeded = unique("opaque-pg-seeded");
    store
        .create_memory_item(&memory_item(&bank, &seeded, &subject), "tester")
        .unwrap();
    store
        .erase_subject(&spec(&bank, &subject, &unique("opaque-pg-request")))
        .unwrap();

    let late = unique("opaque-pg-late");
    for (named, code) in [
        (subject.as_str(), ErrorCode::ErasedSubject),
        ("   ", ErrorCode::InvalidArgument),
    ] {
        let err = write(&store, &bank, &late, named, "late body").unwrap_err();
        assert_eq!(err.code, code, "{}", err.message);
        assert_eq!(stored(&store, &bank, &late), None);
    }
}
