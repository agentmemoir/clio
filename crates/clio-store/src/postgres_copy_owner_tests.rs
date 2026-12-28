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
//! - The erasure of a relayed copy from its own bank and from no other
//! - The upgrade of a database that predates the column
//!
//! ## Does not own
//! - The rules themselves (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::copy_owner_fixtures as rules;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{spec, unique};
use crate::pg_scoped_schema::ScopedSchema;
use crate::sync_store::SyncStore;
use crate::unclear_owner_fixtures as unclear;
use clio_types::ErrorCode;

#[test]
fn pg_an_erasure_takes_owned_and_unknown_copies() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::an_erasure_takes_owned_and_unknown_copies(&schema.open());
}

#[test]
fn pg_an_erasure_takes_copies_with_an_unreadable_owner() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::an_erasure_takes_copies_with_an_unreadable_owner(&schema.open());
}

#[test]
fn pg_an_unreadable_owner_alone_is_erasable() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::an_unreadable_owner_alone_is_erasable(&schema.open());
}

#[test]
fn pg_an_erasure_keeps_a_plain_triple_that_names_another_subject() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::an_erasure_keeps_a_plain_triple_that_names_another_subject(&schema.open());
}

#[test]
fn pg_only_an_unowned_copy_is_blanked_on_request() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::only_an_unowned_copy_is_blanked_on_request(&schema.open());
}

#[test]
fn pg_a_refused_link_with_no_known_subject_is_blanked_by_any_covering_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::a_refused_link_with_no_known_subject_is_blanked_by_any_covering_erasure(
        &schema.open(),
    );
}

#[test]
fn pg_a_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::a_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(
        &schema.open(),
    );
}

#[test]
fn pg_a_sealed_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::a_sealed_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(
        &schema.open(),
    );
}

#[test]
fn pg_a_relayed_copy_alone_is_erased() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::a_relayed_copy_alone_is_erased(&schema.open());
}

/// A subject whose only trace is a relayed copy, in the journal or among the
/// dead letters, is erasable from the bank that keeps the copy. A bank that holds
/// nothing of it is answered as for an unknown subject, and the copy stays.
#[test]
fn pg_a_relayed_copy_alone_is_erasable_from_its_own_bank_only() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let [home, relay] = ["owner-home", "owner-relay"].map(unique);
    let [journaled, refused] = ["journaled", "refused"].map(unique);
    store
        .journal_append(&rules::journal(
            &relay,
            "copy",
            "task",
            Some(rules::owned_by(&journaled)),
        ))
        .expect("journal");
    store
        .dead_letter_open(&rules::dead_letter(
            &relay,
            "copy",
            "task",
            Some(rules::owned_by(&refused)),
        ))
        .expect("dead letter");

    for subject in [&journaled, &refused] {
        let elsewhere = store.erase_subject(&spec(&home, subject, &unique("request")));
        assert_eq!(elsewhere.unwrap_err().code, ErrorCode::NotFound);
    }
    assert!(!rules::journal_blanked(&store, &relay, "copy"));
    assert!(!rules::letter_blanked(&store, &relay, "copy"));

    store
        .erase_subject(&spec(&relay, &journaled, &unique("request")))
        .expect("a journaled copy is erasable content");
    assert!(rules::journal_blanked(&store, &relay, "copy"));
    assert!(!rules::letter_blanked(&store, &relay, "copy"));

    store
        .erase_subject(&spec(&relay, &refused, &unique("request")))
        .expect("a dead letter is erasable content");
    assert!(rules::letter_blanked(&store, &relay, "copy"));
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

#[test]
fn pg_an_unreadable_row_is_blanked_as_it_was_read() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    rules::an_unreadable_row_is_blanked_as_it_was_read(&schema.open());
}

#[test]
fn pg_a_reopened_dead_letter_takes_nothing_from_another_envelope() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::a_reopened_dead_letter_takes_nothing_from_another_envelope(&schema.open());
}

#[test]
fn pg_a_refused_change_that_names_no_subject_keeps_no_content_in_a_store_with_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    unclear::a_refused_change_that_names_no_subject_keeps_no_content_in_a_store_with_an_erasure(
        &schema.open(),
    );
}
