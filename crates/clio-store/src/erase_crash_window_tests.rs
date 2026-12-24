// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite erasure crash-window tests: the
//! shred marker must be durable before the irreversible DEK destroy, and a
//! refused destroy must leave the subject closed and the request retryable.
//!
//! ## Owns
//! - The refused-destroy and failed-destroy scenarios and their marker and
//!   tombstone claims, including which attempts may read a destroy error as a
//!   retry
//!
//! ## Does not own
//! - The erasure transaction under test (`sqlite_erase`)
//! - The provider that stops at the destroy call (`erase_crash_window_fixtures`)
//! - Shared erasure fixtures and assertions (`erase_test_support`)
//!
//! ## Boundary
//!
//! Changes to what an erasure crash leaves durable should normally require
//! changes here. Changes to the purge SQL itself should not require changes
//! here.
//!
//! Keep this module focused on the erasure crash window.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::compliance_store::erase_crash_window_fixtures::{DestroyWindow, Scratch};
use crate::dek::DekProvider;
use crate::erase_test_support::{memory_item, seed, spec, unique};
use crate::item_persist::shredded_subject_err;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store::SyncStore;
use clio_types::ErrorCode;
use std::sync::atomic::Ordering;

/// On an on-disk store, the shred marker is already visible to a second
/// connection when the erasure asks the KMS to destroy the key, and the erase
/// still completes with the key destroyed afterwards.
#[test]
fn sqlite_the_shred_marker_is_durable_before_the_dek_destroy() {
    let scratch = Scratch::new();
    let path = scratch.db();
    let window = DestroyWindow::on_disk(&path);
    let store = SqliteStore::open(&path, window.as_provider()).expect("open the on-disk store");
    let bank = unique("crash-bank");
    let subject = unique("crash-subject");
    seed(&store, &bank, &subject);
    let request = unique("crash-request");

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect("the erasure completes");
    assert_eq!(outcome.tombstones_written, 2, "{outcome:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        1,
        "the destroy ran once"
    );
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());
    assert!(store.subject_dek_destroyed(&bank, &subject).unwrap());
    let slot = crate::subject_bank_slot(window.as_ref(), &bank, &subject).unwrap();
    assert_eq!(
        window.ensure_dek(&slot).unwrap_err().code,
        ErrorCode::ErasedSubject
    );
}

/// A destroy that fails without destroying the key still leaves the committed
/// marker in place, so the subject is closed for writes and the request has no
/// tombstone; the same request then completes once the provider accepts the
/// destroy.
#[test]
fn sqlite_a_refused_destroy_leaves_the_subject_closed_and_the_request_retryable() {
    let window = DestroyWindow::refusing_until(1);
    let store =
        SqliteStore::open_in_memory(window.as_provider()).expect("open the in-memory store");
    let bank = unique("crash-bank");
    let subject = unique("crash-subject");
    seed(&store, &bank, &subject);
    let request = unique("crash-request");

    let mut key_destroyed = false;
    let err = store
        .erase_subject_noting_key(&spec(&bank, &subject, &request), &mut key_destroyed)
        .expect_err("a refused destroy fails the erasure");
    assert!(!key_destroyed, "the key is still live");
    assert_eq!(err.code, ErrorCode::Internal, "{err:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        1,
        "the destroy was attempted once"
    );
    // The marker committed before the attempted destroy, so the subject is
    // closed for writes even though the key is still live.
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());
    assert!(!store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert!(
        store.read_tombstones(&bank, &request).unwrap().is_empty(),
        "the failed attempt writes no tombstone"
    );
    let refused_item = unique("crash-late-item");
    let refused = store
        .create_memory_item(&memory_item(&bank, &refused_item, &subject), "tester")
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::ErasedSubject);
    assert_eq!(refused, shredded_subject_err(&subject));

    // The provider accepts the destroy now: the same request completes.
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect("the retried erasure completes");
    assert_eq!(outcome.tombstones_written, 2, "{outcome:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        2,
        "the retry attempts the destroy again"
    );
    assert!(store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert_eq!(store.read_tombstones(&bank, &request).unwrap().len(), 2);
    assert!(
        store
            .get_memory_item(&bank, &refused_item)
            .unwrap()
            .is_none(),
        "the refused write left no item row"
    );
}

/// A first attempt whose destroy destroys the key and then reports a failure
/// must not be read as a retry: the marker was not shredded when the attempt
/// began, so the error surfaces, and only the next attempt completes the
/// erasure.
#[test]
fn sqlite_a_first_attempt_does_not_tolerate_a_destroy_error() {
    let window = DestroyWindow::failing_after_once(1);
    let store =
        SqliteStore::open_in_memory(window.as_provider()).expect("open the in-memory store");
    let bank = unique("crash-bank");
    let subject = unique("crash-subject");
    seed(&store, &bank, &subject);
    let request = unique("crash-request");

    let mut key_destroyed = false;
    let err = store
        .erase_subject_noting_key(&spec(&bank, &subject, &request), &mut key_destroyed)
        .expect_err("a first-attempt destroy error fails the erasure");
    assert!(key_destroyed, "the erasure reports the key loss itself");
    assert_eq!(err.code, ErrorCode::Internal, "{err:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        1,
        "the destroy was attempted once"
    );
    // The marker committed before the failed destroy, so the subject is
    // closed for writes, and the failure kept the ledger empty.
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());
    assert!(
        store.read_tombstones(&bank, &request).unwrap().is_empty(),
        "the failed attempt writes no tombstone"
    );

    // The marker is shredded now and the key is gone, so this attempt is the
    // retry the tolerance exists for, even though the destroy reports Ok.
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect("the retried erasure completes");
    assert_eq!(outcome.tombstones_written, 2, "{outcome:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        2,
        "the retry attempts the destroy again"
    );
    assert!(store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert_eq!(store.read_tombstones(&bank, &request).unwrap().len(), 2);
}

/// A retry that meets a destroy error over the marker an earlier attempt
/// committed belongs to the same erasure, so it completes: the key is gone and
/// the tombstones land.
#[test]
fn sqlite_a_retry_tolerates_a_destroy_error_over_the_committed_marker() {
    // The first attempt refuses before destroying; the second destroys the key
    // and then reports a failure.
    let window = DestroyWindow::failing_after_once(2);
    let store =
        SqliteStore::open_in_memory(window.as_provider()).expect("open the in-memory store");
    let bank = unique("crash-bank");
    let subject = unique("crash-subject");
    seed(&store, &bank, &subject);
    let request = unique("crash-request");

    let err = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect_err("a refused destroy fails the erasure");
    assert_eq!(err.code, ErrorCode::Internal, "{err:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        1,
        "the destroy was attempted once"
    );
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());
    assert!(!store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert!(
        store.read_tombstones(&bank, &request).unwrap().is_empty(),
        "the failed attempt writes no tombstone"
    );

    // The marker was already shredded by the first attempt, so the destroy
    // error cannot hide a first-attempt failure and the erasure completes.
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect("the retry completes although the destroy reported an error");
    assert_eq!(outcome.tombstones_written, 2, "{outcome:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        2,
        "the retry attempted the destroy again"
    );
    assert!(store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert_eq!(store.read_tombstones(&bank, &request).unwrap().len(), 2);
}

/// A retry over the committed marker whose destroy fails while the key survives
/// must not be read as the tolerated case: the marker being shredded is not
/// enough, so the destroy error surfaces, the marker stays committed, no
/// tombstone is written, and only a later attempt with a working destroy
/// completes the erasure.
#[test]
fn sqlite_a_retry_with_a_live_key_still_reports_the_destroy_error() {
    // Both attempts refuse before destroying, so the second one meets a
    // committed marker and a key that is still live.
    let window = DestroyWindow::refusing_until(2);
    let store =
        SqliteStore::open_in_memory(window.as_provider()).expect("open the in-memory store");
    let bank = unique("crash-bank");
    let subject = unique("crash-subject");
    seed(&store, &bank, &subject);
    let request = unique("crash-request");

    // The first attempt commits the marker and then refuses the destroy.
    let first = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect_err("a refused destroy fails the first attempt");
    assert_eq!(first.code, ErrorCode::Internal, "{first:?}");
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());

    let err = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect_err("a retry over a live key still reports the destroy error");
    assert_eq!(err.code, ErrorCode::Internal, "{err:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        2,
        "the retry attempted the destroy again"
    );
    assert!(store.subject_is_shredded(&bank, &subject).unwrap());
    assert!(
        !store.subject_dek_destroyed(&bank, &subject).unwrap(),
        "the refused destroy left the key alive"
    );
    assert!(
        store.read_tombstones(&bank, &request).unwrap().is_empty(),
        "neither failed attempt writes a tombstone"
    );

    // The provider accepts the destroy now: the third attempt completes.
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &request))
        .expect("the third attempt completes");
    assert_eq!(outcome.tombstones_written, 2, "{outcome:?}");
    assert_eq!(
        window.destroy_calls.load(Ordering::SeqCst),
        3,
        "the third attempt attempts the destroy"
    );
    assert!(store.subject_dek_destroyed(&bank, &subject).unwrap());
    assert_eq!(store.read_tombstones(&bank, &request).unwrap().len(), 2);
}
