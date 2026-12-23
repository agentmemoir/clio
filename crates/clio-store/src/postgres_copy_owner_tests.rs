// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the shared copy-owner rules on
//! Postgres, and for the owner column an earlier database gains on open.
//!
//! ## Owns
//! - One test per rule in a private schema: the backfill reads every bank
//! - The upgrade of a database that predates the column
//!
//! ## Does not own
//! - The rules themselves (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner_fixtures as rules;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::pg_scoped_schema::ScopedSchema;
use crate::sync_store::SyncStore;

#[test]
fn pg_an_erasure_takes_owned_and_unknown_copies() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::an_erasure_takes_owned_and_unknown_copies(&schema.open());
}

#[test]
fn pg_a_relayed_copy_alone_is_erased() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::a_relayed_copy_alone_is_erased(&schema.open());
}

#[test]
fn pg_a_backfill_records_each_missing_owner_once() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::a_backfill_records_each_missing_owner_once(&schema.open());
}

#[test]
fn pg_an_owner_is_found_through_local_records() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::an_owner_is_found_through_local_records(&schema.open());
}

#[test]
fn pg_a_reopened_dead_letter_keeps_its_owner_with_its_envelope() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::a_reopened_dead_letter_keeps_its_owner_with_its_envelope(&schema.open());
}

/// A database the previous bootstrap completed has no owner column. The next
/// open adds it, and a stored row reads as a copy of unknown owner.
#[test]
fn pg_an_open_adds_the_owner_column_to_an_earlier_database() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    store
        .journal_append(&rules::journal("b1", "old", "triple", None))
        .expect("journal");
    drop(store);
    schema
        .execute(
            "ALTER TABLE sync_mutations DROP COLUMN copy_owner;
             ALTER TABLE sync_dead_letter DROP COLUMN copy_owner;
             UPDATE schema_settings SET value = '1' WHERE key = 'postgres_bootstrap_version'",
        )
        .expect("earlier shape");

    let store = schema.open();
    let row = store
        .journal_get("b1", "b1-old")
        .expect("read")
        .expect("row");
    assert_eq!(row.copy_owner, None);
    store
        .dead_letter_open(&rules::dead_letter(
            "b1",
            "new",
            "task",
            Some(rules::owned_by("s")),
        ))
        .expect("the dead-letter column is back too");
}
