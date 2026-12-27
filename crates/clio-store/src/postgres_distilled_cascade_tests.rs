// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a discard takes the subject
//! locks of its cascade before it locks a row, also the lock of a unit that is
//! committed while it waits.
//!
//! ## Owns
//! - The two-session discard cases
//!
//! ## Does not own
//! - What the cascade writes (`postgres_distilled_unit_tests`)
//! - The wait probe (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! Changes to the locks a discard takes, or when, should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit::{DistilledUnitRecord, STALE_SOURCE_REMOVED};
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, semantic};
use crate::test_unique::unique;
use postgres::Transaction;

/// An erasure or an item write holds the subject lock while it waits for rows,
/// so a discard takes that lock before it locks one.
#[test]
fn a_discard_takes_the_subject_lock_before_it_locks_a_row() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-order"), unique("s-order"));
    let source = semantic(&bank, &subject, "source");
    store.create_memory_item(&source, "agent").unwrap();
    let unit_id = format!("hub-distill:{bank}:claims");
    let first = hub_item(&bank, &unit_id, &subject, "claims", &[&source.id]);
    let unit = record(&bank, &unit_id, "claims", std::slice::from_ref(&source.id));
    store.commit_distilled_unit(&first, &unit, "agent").unwrap();

    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder: i32 = tx.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
    lock_subject_write_tx(&mut tx, &subject).unwrap();
    std::thread::scope(|scope| {
        let discard =
            scope.spawn(|| store.discard_item(&bank, &source.id, "wrong", LATER, "agent"));
        let waited = is_waited_for(holder, || discard.is_finished());
        // The holder of the lock goes on to the row, as an erasure does.
        let row = tx.execute(
            "UPDATE items SET updated_at = $1 WHERE id = $2 AND bank_id = $3",
            &[&LATER, &source.id, &bank],
        );
        let committed = row.and_then(|_| tx.commit());
        discard.join().unwrap().unwrap();
        committed.unwrap();
        assert!(waited, "the discard did not wait for the subject lock");
    });
    let kept = store.get_distilled_unit(&bank, &unit_id).unwrap().unwrap();
    assert_eq!(
        kept.stale_reason.as_deref(),
        Some(crate::distilled_unit::STALE_SOURCE_REMOVED)
    );
}

/// Commit a unit that cites `source_id`, in `subject`.
fn commit_citing(
    store: &PostgresStore,
    bank: &str,
    subject: &str,
    hub: &str,
    source_id: &str,
) -> DistilledUnitRecord {
    let unit_id = format!("hub-distill:{bank}:{hub}");
    let item = hub_item(bank, &unit_id, subject, hub, &[source_id]);
    let unit = record(bank, &unit_id, hub, &[source_id.to_owned()]);
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    unit
}

/// Discard a source while a second unit that cites it is committed during the
/// discard's wait. A writer then holds that unit's subject lock, and `write` is
/// what it does. Returns the unit as it is after both.
fn discard_while_a_unit_is_committed(
    write: impl FnOnce(&mut Transaction<'_>, &DistilledUnitRecord, &str, &str),
) -> DistilledUnitRecord {
    let (_guard, store) = pg_store();
    let url = crate::db_url::postgres_url_from_env();
    let committer = PostgresStore::open(url.as_str(), store.kms().clone()).unwrap();
    let bank = unique("b-grow");
    // Byte order: the first unit, the second unit, the source.
    let (first, second) = (unique("s0-first"), unique("s1-second"));
    let subject = unique("s2-source");
    let source = semantic(&bank, &subject, "source");
    store.create_memory_item(&source, "agent").unwrap();
    commit_citing(&store, &bank, &first, "claims", &source.id);

    let mut one = connect();
    let mut held = one.transaction().unwrap();
    let holder = session_of(&mut held);
    lock_subject_write_tx(&mut held, &first).unwrap();
    let mut two = connect();
    // A deadlock ends the discard, not this session.
    two.batch_execute("SET deadlock_timeout = '1h'").unwrap();
    let mut writer = two.transaction().unwrap();
    let writing = session_of(&mut writer);
    let (waited, late) = std::thread::scope(|scope| {
        let discard =
            scope.spawn(|| store.discard_item(&bank, &source.id, "wrong", LATER, "agent"));
        let mut waited = is_waited_for(holder, || discard.is_finished());
        let late = commit_citing(&committer, &bank, &second, "later", &source.id);
        lock_subject_write_tx(&mut writer, &second).unwrap();
        held.commit().unwrap();
        waited &= is_waited_for(writing, || discard.is_finished());
        write(&mut writer, &late, &subject, &source.id);
        writer.commit().unwrap();
        discard.join().unwrap().unwrap();
        (waited, late)
    });
    assert!(waited, "the discard did not wait for both subject locks");
    let kept = store
        .get_distilled_unit(&bank, &late.item_id)
        .unwrap()
        .unwrap();
    assert_eq!(kept.stale_reason.as_deref(), Some(STALE_SOURCE_REMOVED));
    kept
}

/// A revision of the late unit locks its subject and then the source.
#[test]
fn a_discard_locks_a_unit_committed_while_it_waited_before_it_locks_a_row() {
    discard_while_a_unit_is_committed(|writer, _, subject, source_id| {
        lock_subject_write_tx(writer, subject).unwrap();
        writer
            .execute(
                "UPDATE items SET updated_at = $1 WHERE id = $2",
                &[&LATER, &source_id],
            )
            .unwrap();
    });
}

#[test]
fn a_discard_keeps_what_a_writer_stored_in_a_unit_committed_while_it_waited() {
    let kept = discard_while_a_unit_is_committed(|writer, late, _, _| {
        writer
            .execute(
                "UPDATE distilled_units SET marker = 'newer' WHERE item_id = $1",
                &[&late.item_id],
            )
            .unwrap();
    });
    assert_eq!(kept.marker, "newer");
}
