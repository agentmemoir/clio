// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which lock a PostgreSQL write waits
//! for before it uses a subject's key.
//!
//! ## Owns
//! - The two-session cases of the resolver and of the belief context correction
//! - The second connection and wait probes other lock cases share
//! - An open held behind a subject lock, with the advisory locks it holds there
//!
//! ## Does not own
//! - The slot and marker scenarios (`postgres_subject_slot_tests`)
//!
//! ## Boundary
//!
//! Changes to which lock a write takes, or when, should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use super::{lock_subject_writes_tx, subject_is_shredded_postgres_tx, subject_slot_postgres};
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::DekProvider;
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{give_own_key, semantic};
use crate::test_unique::unique;
use clio_types::ErrorCode;
use postgres::{Client, Transaction};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) fn connect() -> Client {
    let url = crate::db_url::postgres_url_from_env();
    crate::pg_tls::connect(url.as_str()).unwrap()
}

/// The statements `run` sends on a session of its own. The server reports each
/// one it executes to the client as a notice.
pub(crate) fn statements_of(run: impl FnOnce(&mut Client)) -> Vec<String> {
    let url = crate::db_url::postgres_url_from_env();
    let (sent, notices) = std::sync::mpsc::channel();
    let mut config: postgres::Config = url.parse().unwrap();
    config.notice_callback(move |notice| {
        let _ = sent.send(notice.message().to_owned());
    });
    let mut client = config.connect(postgres::NoTls).unwrap();
    crate::store_gate::mark_postgres(&mut client).unwrap();
    client
        .batch_execute("SET client_min_messages = log; SET log_statement = 'all'")
        .unwrap();
    run(&mut client);
    notices.try_iter().collect()
}

/// The server process of the session `tx` runs in.
pub(crate) fn session_of(tx: &mut Transaction<'_>) -> i32 {
    tx.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0)
}

/// The session that comes to wait for the session `holder` before the writer
/// under test ends, when one does.
pub(crate) fn waiter_for(holder: i32, writer_ended: impl Fn() -> bool) -> Option<i32> {
    let mut observer = connect();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !writer_ended() && Instant::now() < deadline {
        let waiter = observer
            .query_opt(
                "SELECT pid FROM pg_stat_activity
                 WHERE $1 = ANY(pg_blocking_pids(pid)) LIMIT 1",
                &[&holder],
            )
            .unwrap();
        if let Some(row) = waiter {
            return Some(row.get(0));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// Whether some session comes to wait for the session `holder` before the
/// writer under test ends.
pub(crate) fn is_waited_for(holder: i32, writer_ended: impl Fn() -> bool) -> bool {
    waiter_for(holder, writer_ended).is_some()
}

/// Open a store while the write lock of `subject` is held elsewhere. Returns
/// the store and the advisory locks the open held while it waited for that lock.
pub(crate) fn open_behind(subject: &str, kms: &Arc<dyn DekProvider>) -> (PostgresStore, i64) {
    let url = crate::db_url::postgres_url_from_env();
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    lock_subject_write_tx(&mut tx, subject).unwrap();
    std::thread::scope(|scope| {
        let open = scope.spawn(|| PostgresStore::open(url.as_str(), Arc::clone(kms)));
        let locks = waiter_for(holder, || open.is_finished()).map(|pid| {
            connect()
                .query_one(
                    "SELECT COUNT(*) FROM pg_locks \
                     WHERE pid = $1 AND locktype = 'advisory' AND granted",
                    &[&pid],
                )
                .unwrap()
                .get::<_, i64>(0)
        });
        tx.rollback().unwrap();
        let store = open.join().unwrap().expect("the open succeeds");
        (store, locks.expect("the open waited for the held lock"))
    })
}

/// Run `read` while `holding` is open, require that it waits for that session,
/// commit, and return what it read.
pub(crate) fn after_waiting<T: Send>(
    mut holding: Transaction<'_>,
    read: impl FnOnce() -> T + Send,
) -> T {
    let holder = session_of(&mut holding);
    std::thread::scope(|scope| {
        let reader = scope.spawn(read);
        let waited = is_waited_for(holder, || reader.is_finished());
        holding.commit().unwrap();
        let seen = reader.join().unwrap();
        assert!(waited, "nothing waited for the holder");
        seen
    })
}

/// A pair without a row has nothing to lock but its subject.
#[test]
fn the_resolver_waits_for_the_subject_lock() {
    let (_guard, _store) = pg_store();
    let (bank, subject) = (unique("b-held"), unique("s-held"));
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    lock_subject_write_tx(&mut tx, &subject).unwrap();
    let slot = after_waiting(tx, || {
        let mut client = connect();
        let mut reader = client.transaction().unwrap();
        subject_slot_postgres(&mut reader, &bank, &subject)
    });
    assert_eq!(slot.unwrap(), subject);
}

/// The row of the pair is read under a row lock: a guard that seals nothing
/// waits for an uncommitted change of it and answers from the committed row.
#[test]
fn a_guard_waits_for_an_in_flight_change_of_the_pair_row() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-row"), unique("s-row"));
    give_own_key(&store, &bank, &subject);
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    tx.execute(
        "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
         WHERE bank_id = $1 AND subject_id = $2",
        &[&bank, &subject],
    )
    .unwrap();
    let erased = after_waiting(tx, || {
        let mut client = connect();
        let mut reader = client.transaction().unwrap();
        subject_is_shredded_postgres_tx(&mut reader, &bank, &subject)
    });
    assert!(erased.unwrap());
}

/// An erasure holds the subject lock while it rewrites belief rows, so a
/// context correction takes that lock before it locks the row.
#[test]
fn a_context_correction_takes_the_subject_lock_before_it_locks_the_belief() {
    let (_guard, store) = pg_store();
    let (bank, subject, id) = (unique("b-ctx"), unique("s-ctx"), unique("bel-ctx"));
    store
        .create_belief(&mk_belief(&id, &bank, &subject), "agent")
        .unwrap();
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    lock_subject_write_tx(&mut tx, &subject).unwrap();
    std::thread::scope(|scope| {
        let correction = scope.spawn(|| {
            store.correct_belief_context(&bank, &id, "at home", "a better value", "agent")
        });
        let waited = is_waited_for(holder, || correction.is_finished());
        // The holder of the lock goes on to the row, as an erasure does.
        let row = tx.query_one(
            "SELECT 1 FROM beliefs WHERE id = $1 AND bank_id = $2 FOR UPDATE NOWAIT",
            &[&id, &bank],
        );
        let committed = row.and_then(|_| tx.commit());
        correction.join().unwrap().unwrap();
        committed.expect("the correction held the row while it waited");
        assert!(waited, "the correction did not wait for the subject lock");
    });
}

/// The row of the pair is read under a row lock, so an uncommitted change of it
/// is waited for, even from a session that takes no subject lock.
#[test]
fn a_write_waits_for_an_in_flight_change_of_the_pair_row() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-wait"), unique("s-wait"));
    give_own_key(&store, &bank, &subject);
    let item = semantic(&bank, &subject, "late");

    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    tx.execute(
        "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
         WHERE bank_id = $1 AND subject_id = $2",
        &[&bank, &subject],
    )
    .unwrap();
    let refused = after_waiting(tx, || store.create_memory_item(&item, "agent"));
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
}

/// One statement takes the locks of several subjects in byte order: while it
/// waits for the middle one, it holds the first and not the last.
#[test]
fn several_subjects_are_locked_in_byte_order() {
    let _guard = crate::lock_pg_test();
    let run = unique("s-order");
    // Byte order puts the upper case letter first; a language order does not.
    let [first, middle, last] = ["B", "a", "c"].map(|s| format!("{run}-{s}"));
    let (mut other, mut third) = (connect(), connect());
    let mut held = other.transaction().unwrap();
    let holder = session_of(&mut held);
    lock_subject_write_tx(&mut held, &middle).unwrap();
    std::thread::scope(|scope| {
        let write = scope.spawn(|| {
            let mut client = connect();
            let mut tx = client.transaction().unwrap();
            lock_subject_writes_tx(&mut tx, vec![&last, &middle, &first, &last])
        });
        let waited = is_waited_for(holder, || write.is_finished());
        let free = [&first, &last].map(|subject| {
            let probe = "SELECT pg_try_advisory_xact_lock(hashtext('subject-key:' || $1))";
            third
                .query_one(probe, &[subject])
                .unwrap()
                .get::<_, bool>(0)
        });
        held.rollback().unwrap();
        write.join().unwrap().unwrap();
        assert!(waited);
        assert_eq!(free, [false, true]);
    });
}
