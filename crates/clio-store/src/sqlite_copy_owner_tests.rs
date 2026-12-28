// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the shared copy-owner rules on SQLite.
//!
//! ## Owns
//! - One test per rule on an in-memory store
//!
//! ## Does not own
//! - The rules themselves (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner::{CopyOwnerStore, CopyTable, OwnedCopy};
use crate::copy_owner_fixtures as rules;
use crate::erase_test_support::{local_kms, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::subject_slot::begin_subject_write;
use crate::subject_slot::subject_slot_fixtures::on_sqlite;
use crate::sync_store::SyncStore;
use crate::unclear_owner_fixtures as unclear;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).expect("sqlite")
}

#[test]
fn an_erasure_takes_owned_and_unknown_copies() {
    rules::an_erasure_takes_owned_and_unknown_copies(&store());
}

#[test]
fn an_erasure_takes_copies_with_an_unreadable_owner() {
    unclear::an_erasure_takes_copies_with_an_unreadable_owner(&store());
}

#[test]
fn an_unreadable_owner_alone_is_erasable() {
    unclear::an_unreadable_owner_alone_is_erasable(&store());
}

#[test]
fn an_erasure_keeps_a_plain_triple_that_names_another_subject() {
    unclear::an_erasure_keeps_a_plain_triple_that_names_another_subject(&store());
}

#[test]
fn only_an_unowned_copy_is_blanked_on_request() {
    unclear::only_an_unowned_copy_is_blanked_on_request(&store());
}

#[test]
fn a_refused_link_with_no_known_subject_is_blanked_by_any_covering_erasure() {
    unclear::a_refused_link_with_no_known_subject_is_blanked_by_any_covering_erasure(&store());
}

#[test]
fn a_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure() {
    unclear::a_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(&store());
}

#[test]
fn a_sealed_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure() {
    unclear::a_sealed_refused_change_that_names_no_subject_is_blanked_by_any_covering_erasure(
        &store(),
    );
}

/// The backfill reads the state of a subject before it writes. While another
/// connection writes, it waits for the lock instead of failing on the upgrade
/// from that read.
#[test]
fn a_backfill_waits_for_another_writer() {
    on_sqlite(|open| {
        let (writer, store) = (open(), open());
        let bank = unique("owner-busy");
        store
            .journal_append(&rules::journal(&bank, "row", "task", None))
            .expect("journal");
        let copy = OwnedCopy {
            bank_id: bank.clone(),
            sync_mutation_id: format!("{bank}-row"),
            owner: rules::owned_by("subject"),
            unnamed: false,
        };
        let (done, result) = channel();
        std::thread::scope(|scope| {
            writer
                .with_conn(|conn| {
                    let tx = begin_subject_write(conn, "test begin")?;
                    scope
                        .spawn(|| done.send(store.record_copy_owners(CopyTable::Journal, &[copy])));
                    // A slow thread can only hide a failure here, never cause one.
                    let early = result.recv_timeout(Duration::from_millis(300));
                    assert!(matches!(early, Err(RecvTimeoutError::Timeout)), "{early:?}");
                    tx.commit().am("test commit")
                })
                .expect("writer");
            result
                .recv_timeout(Duration::from_secs(60))
                .expect("the backfill ends")
                .expect("record");
        });
        let row = store.journal_get(&bank, &format!("{bank}-row"));
        assert_eq!(
            row.expect("read").expect("row").copy_owner,
            Some(rules::owned_by("subject"))
        );
    });
}

#[test]
fn a_relayed_copy_alone_is_erased() {
    rules::a_relayed_copy_alone_is_erased(&store());
}

#[test]
fn a_backfill_records_each_missing_owner_once() {
    rules::a_backfill_records_each_missing_owner_once(&store());
}

#[test]
fn an_owner_is_found_through_local_records() {
    rules::an_owner_is_found_through_local_records(&store());
}

#[test]
fn a_reopened_dead_letter_keeps_its_owner_with_its_envelope() {
    rules::a_reopened_dead_letter_keeps_its_owner_with_its_envelope(&store());
}

#[test]
fn an_unreadable_row_is_blanked_as_it_was_read() {
    rules::an_unreadable_row_is_blanked_as_it_was_read(&store());
}

#[test]
fn a_reopened_dead_letter_takes_nothing_from_another_envelope() {
    unclear::a_reopened_dead_letter_takes_nothing_from_another_envelope(&store());
}

#[test]
fn a_refused_change_that_names_no_subject_keeps_no_content_in_a_store_with_an_erasure() {
    unclear::a_refused_change_that_names_no_subject_keeps_no_content_in_a_store_with_an_erasure(
        &store(),
    );
}
