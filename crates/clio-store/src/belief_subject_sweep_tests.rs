// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the old generated belief
//! subject names: after the move, neither the key store nor any key row or
//! journal envelope holds `belief:<proposition>`, a slot a journal row is
//! still sealed under stays, and a belief erased before the move is still
//! refused under its keyed subject. SQLite and Postgres.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::belief_subject::MOVED;
use crate::belief_subject::belief_subject_slot_tests::released_belief;
use crate::dek::{DekProvider, LocalDevKms};
use crate::journal_seal::BATCH;
use crate::journal_seal::journal_seal_tests::{open_row, sealed_row, slot_of};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, open_behind, session_of,
};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, give_own_key, on_sqlite, shared_refs,
};
use crate::sync_store::SyncStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::{BeliefObject, proposition_key};
use serde_json::json;
use std::sync::Arc;

/// True when the key store holds a slot of that name, live or destroyed.
fn has_slot(kms: &LocalDevKms, name: &str) -> bool {
    !kms.diagnose_masked(name).ends_with("status=absent")
}

/// A belief the way v0.2.3 stored one written without `subject_id`, plus a
/// journal copy sealed under its generated subject.
fn write_v0_2_3(store: &impl SlotStore, kms: &dyn DekProvider, bank: &str) -> BeliefObject {
    let mut belief = mk_belief(&unique("bel-gen"), bank, "");
    belief.proposition = format!("{} {}", belief.proposition, unique("n"));
    belief.subject_id = format!("belief:{}", belief.proposition);
    released_belief(store, &belief);
    let payload = json!({"id": belief.id, "subject_id": belief.subject_id, "proposition": belief.proposition});
    let row = sealed_row(kms, bank, &unique("m-bel"), &belief.subject_id, &payload);
    store.journal_append(&row).unwrap();
    belief
}

fn key_rows(store: &SqliteStore, subject: &str) -> i64 {
    store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT COUNT(*) FROM subject_keys WHERE subject_id = ?1",
                    [subject],
                    |r| r.get(0),
                )
                .unwrap())
        })
        .unwrap()
}

fn mark_text_key(store: &SqliteStore, belief: &BeliefObject) {
    store
        .test_execute(&format!(
            "UPDATE beliefs SET proposition_key = '{}' WHERE id = '{}'",
            proposition_key(&belief.proposition),
            belief.id
        ))
        .unwrap();
}

#[test]
fn no_key_store_slot_or_journal_envelope_keeps_the_old_name_after_the_move() {
    let dir = scratch_dir("bel-sweep");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-sweep");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_v0_2_3(&store, kms.as_ref(), &bank);
        mark_text_key(&store, &belief);
        belief
    };
    assert!(has_slot(&kms, &belief.subject_id));

    let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    let keyed = format!("belief:{}", belief.id);
    assert!(
        !has_slot(&kms, &belief.subject_id),
        "the key store forgot the old name"
    );
    assert_eq!(key_rows(&store, &belief.subject_id), 0);
    let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
    assert_eq!(read.subject_id, keyed);
    assert_eq!(read.proposition, belief.proposition);
    let journal = store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT content_sealed FROM sync_mutations WHERE bank_id = ?1",
                    [&bank],
                    |r| r.get::<_, String>(0),
                )
                .unwrap())
        })
        .unwrap();
    assert_eq!(slot_of(&journal), keyed);
    drop(store);
    let file = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    assert!(
        !file.contains(&belief.proposition),
        "no byte of the file holds the text"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_slot_a_journal_row_is_still_sealed_under_stays_marked() {
    let dir = scratch_dir("bel-sweep-kept");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-sweep-kept");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_v0_2_3(&store, kms.as_ref(), &bank);
        mark_text_key(&store, &belief);
        // A row the reseal cannot open still names the old slot.
        let mut damaged = sealed_row(
            kms.as_ref(),
            &bank,
            "m-damaged",
            &belief.subject_id,
            &json!({}),
        );
        damaged.content_sealed = Some(format!(
            r#"{{"subject_id":"{}","key_version":1,"nonce_b64":"","ciphertext_b64":""}}"#,
            belief.subject_id
        ));
        store.journal_append(&damaged).unwrap();
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert!(
        has_slot(&kms, &belief.subject_id),
        "a row still names the slot"
    );
    assert_eq!(
        key_rows(&store, &belief.subject_id),
        1,
        "the row stays marked"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_erased_before_the_move_stays_refused_under_its_keyed_subject() {
    let dir = scratch_dir("bel-sweep-erased");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-sweep-erased");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_v0_2_3(&store, kms.as_ref(), &bank);
        // v0.2.3 destroyed the key, marked the key row and kept the belief.
        kms.destroy_dek(&belief.subject_id).unwrap();
        store
            .test_execute(&format!(
                "UPDATE subject_keys SET shredded_at = '2026-01-01T00:00:00Z', \
                 status = 'shredded' WHERE subject_id = '{}'",
                belief.subject_id
            ))
            .unwrap();
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    let keyed = format!("belief:{}", belief.id);
    assert!(
        !has_slot(&kms, &belief.subject_id),
        "the destroyed text slot is gone"
    );
    assert_eq!(key_rows(&store, &belief.subject_id), 0);
    assert!(kms.dek_destroyed(&keyed).unwrap());
    assert!(
        store.subject_is_shredded(&bank, &keyed).unwrap(),
        "a replayed copy is refused"
    );
    assert_eq!(store.restored_subject(&bank, &belief).unwrap(), keyed);
    let mut copy = belief.clone();
    copy.subject_id = keyed;
    assert!(
        store.create_belief(&copy, "agent").is_err(),
        "an imported copy is refused"
    );
    drop(store);
    let file = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    assert!(
        !file.contains(&belief.proposition),
        "no byte of the file holds the text"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn postgres_no_key_store_slot_or_key_row_keeps_the_old_name_after_the_move() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let bank = unique("pg-bank-sweep");
    let belief = {
        let store = PostgresStore::open(url.as_str(), Arc::clone(&dyn_kms)).unwrap();
        let belief = write_v0_2_3(&store, kms.as_ref(), &bank);
        let text = proposition_key(&belief.proposition);
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE beliefs SET proposition_key = $1 WHERE id = $2",
                    &[&text, &belief.id],
                )
                .am("write the v0.2.3 form")
            })
            .unwrap();
        belief
    };

    let store = PostgresStore::open(url.as_str(), dyn_kms).unwrap();
    assert!(!has_slot(&kms, &belief.subject_id));
    let rows: i64 = store
        .with_client(|c| {
            c.query_one(
                "SELECT COUNT(*)::bigint FROM subject_keys WHERE subject_id = $1",
                &[&belief.subject_id],
            )
            .am("read key rows")
        })
        .unwrap()
        .get(0);
    assert_eq!(rows, 0);
    let journal: String = store
        .with_client(|c| {
            c.query_one(
                "SELECT content_sealed FROM sync_mutations WHERE bank_id = $1",
                &[&bank],
            )
            .am("read journal")
        })
        .unwrap()
        .get(0);
    assert_eq!(slot_of(&journal), format!("belief:{}", belief.id));
}

#[test]
fn postgres_a_belief_erased_before_the_move_stays_refused_under_its_keyed_subject() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let bank = unique("pg-bank-sweep-erased");
    let belief = {
        let store = PostgresStore::open(url.as_str(), Arc::clone(&dyn_kms)).unwrap();
        let belief = write_v0_2_3(&store, kms.as_ref(), &bank);
        // v0.2.3 destroyed the key, marked the key row and kept the belief.
        kms.destroy_dek(&belief.subject_id).unwrap();
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE subject_keys SET shredded_at = '2026-01-01T00:00:00Z', \
                     status = 'shredded' WHERE subject_id = $1",
                    &[&belief.subject_id],
                )
                .am("mark erased")
            })
            .unwrap();
        belief
    };

    let store = PostgresStore::open(url.as_str(), dyn_kms).unwrap();
    let keyed = format!("belief:{}", belief.id);
    assert!(!has_slot(&kms, &belief.subject_id));
    assert!(store.subject_is_shredded(&bank, &keyed).unwrap());
    let journal: String = store
        .with_client(|c| {
            c.query_one(
                "SELECT content_sealed FROM sync_mutations WHERE bank_id = $1",
                &[&bank],
            )
            .am("read journal")
        })
        .unwrap()
        .get(0);
    assert_eq!(journal, crate::ERASED_SYNC_PAYLOAD);
    let mut copy = belief.clone();
    copy.subject_id = keyed;
    assert!(store.create_belief(&copy, "agent").is_err());
}

/// The sweep removes the shared slot of the old name. A journal row that a bank
/// sealed under its own slot for that subject keeps its key and its envelope.
fn a_row_under_the_slot_of_a_pair_outlives_the_sweep<S: SlotStore>(open: &dyn Fn() -> S) {
    let (bank, own) = (unique("b-swept"), unique("b-own"));
    let store = open();
    let belief = write_v0_2_3(&store, store.keys(), &bank);
    let slot = give_own_key(&store, &own, &belief.subject_id);
    let id = unique("m-own");
    let payload = json!({"id": "bel-other", "subject_id": belief.subject_id});
    let row = sealed_row(store.keys(), &own, &id, &slot, &payload);
    store.journal_append(&row).unwrap();
    drop(store);

    let store = open();
    assert_eq!(shared_refs(&store, &belief.subject_id), NO_REFS);
    assert!(!store.keys().dek_held(&belief.subject_id).unwrap());
    let kept = store.journal_get(&own, &id).unwrap().unwrap();
    assert_eq!(kept.content_sealed, row.content_sealed);
    let sealed = kept.content_sealed.unwrap();
    assert_eq!(open_row(store.keys(), &own, &id, &sealed), payload);
}

#[test]
fn the_sweep_leaves_a_journal_row_under_the_slot_of_a_pair_readable() {
    on_sqlite(|open| a_row_under_the_slot_of_a_pair_outlives_the_sweep(open));
}

#[test]
fn postgres_the_sweep_leaves_a_journal_row_under_the_slot_of_a_pair_readable() {
    on_postgres(|open| a_row_under_the_slot_of_a_pair_outlives_the_sweep(open));
}

/// Every subject lock takes room in a table of fixed size, so the sweep takes a
/// transaction for each group of marked rows.
#[test]
fn postgres_open_sweeps_marked_rows_in_groups() {
    let _guard = crate::lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let url = crate::db_url::postgres_url_from_env();
    drop(PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap());
    let prefix = unique("belief:marked");
    let subjects: Vec<String> = (0..12 * BATCH).map(|n| format!("{prefix}-{n}")).collect();
    let mut client = connect();
    client
        .execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, created_at) \
             SELECT s, $2, '2026-01-01T00:00:00Z' FROM unnest($1::text[]) AS s",
            &[&subjects, &MOVED],
        )
        .unwrap();
    // The sweep locks the rows one at a time, in byte order.
    let (_store, locks) = open_behind(subjects.iter().max().unwrap(), &kms);
    assert!(locks <= i64::try_from(BATCH).unwrap(), "{locks} locks");
    let left: i64 = client
        .query_one(
            "SELECT COUNT(*) FROM subject_keys WHERE subject_id = ANY($1)",
            &[&subjects],
        )
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "every marked row swept");
}

/// A write of several subjects locks them in byte order, so a sweep that waits
/// for one of them holds none that sorts after it.
#[test]
fn postgres_sweep_locks_the_subjects_of_a_group_in_byte_order() {
    let _guard = crate::lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap();
    let run = unique("belief:order");
    // Byte order puts the upper case letter first; a language order does not.
    let subjects: Vec<String> = ["B", "a"]
        .iter()
        .flat_map(|letter| {
            (0..8)
                .map(|n| format!("{run}-{letter}{n}"))
                .collect::<Vec<_>>()
        })
        .collect();
    let (mut client, mut other) = (connect(), connect());
    client
        .execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, created_at) \
             SELECT s, $2, '2026-01-01T00:00:00Z' FROM unnest($1::text[]) AS s",
            &[&subjects, &MOVED],
        )
        .unwrap();
    let scanned: Vec<String> = client
        .query(&super::candidates(), &[])
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .filter(|subject| subjects.contains(subject))
        .collect();
    // A subject the scan gives right after one that byte order puts after it.
    let blocked = &scanned
        .windows(2)
        .find(|pair| pair[1] < pair[0])
        .expect("the scan gives byte order by itself")[1];
    let after: Vec<&String> = subjects.iter().filter(|s| *s > blocked).collect();

    let mut held = other.transaction().unwrap();
    let holder = session_of(&mut held);
    lock_subject_write_tx(&mut held, blocked).unwrap();
    std::thread::scope(|scope| {
        let sweep = scope.spawn(|| store.with_client(|c| super::sweep_postgres(c, kms.as_ref())));
        let waited = is_waited_for(holder, || sweep.is_finished());
        let free: bool = client
            .query_one(
                "SELECT bool_and(pg_try_advisory_xact_lock(hashtext('subject-key:' || s))) \
                 FROM unnest($1::text[]) AS s",
                &[&after],
            )
            .unwrap()
            .get(0);
        held.rollback().unwrap();
        sweep.join().unwrap().unwrap();
        assert!(waited, "the sweep did not wait for the held subject");
        assert!(free, "the sweep locked a later subject first");
    });
}
