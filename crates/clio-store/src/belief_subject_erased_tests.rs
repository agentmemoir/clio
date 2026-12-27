// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of beliefs whose generated subject
//! was erased before the move: their rows and the key row that name the
//! proposition go, the subject stays erased, and a bank with a key of its own
//! for the subject keeps its beliefs. SQLite and Postgres.
//!
//! ## Boundary
//!
//! A change to what is dropped for such a subject should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::belief_subject::belief_subject_slot_tests::{generated, released_belief};
use crate::compliance_store::ComplianceStore;
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::{as_released, spec};
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, give_own_key, on_sqlite, shared_refs, shred_own_key, shred_shared_key,
};
use crate::sync_store::SyncStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::BeliefObject;
use std::sync::Arc;

fn stored(store: &SqliteStore, bank: &str) -> BeliefObject {
    let belief = generated(bank);
    released_belief(store, &belief);
    belief
}

#[test]
fn a_belief_erased_before_the_move_leaves_no_text_key_row_and_stays_erased() {
    let dir = scratch_dir("bel-erased");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-erased");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = stored(&store, &bank);
        assert_eq!(
            store.restored_subject(&bank, &belief).unwrap(),
            format!("belief:{}", belief.id)
        );
        store
            .erase_subject(&spec(&bank, &belief.subject_id, &unique("req")))
            .unwrap();
        assert_ne!(shared_refs(&store, &belief.subject_id), NO_REFS);
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert_eq!(shared_refs(&store, &belief.subject_id), NO_REFS);
    assert!(
        store
            .subject_is_shredded(&bank, &belief.subject_id)
            .unwrap()
    );
    // A replayed copy keeps the erased name, so the write is refused.
    assert_eq!(
        store.restored_subject(&bank, &belief).unwrap(),
        belief.subject_id
    );
    assert!(store.create_belief(&belief, "agent").is_err());
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_an_earlier_erasure_left_behind_is_purged_at_open() {
    let dir = scratch_dir("bel-left");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-left");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = stored(&store, &bank);
        // v0.2.3 destroyed the key, marked the key row and kept the belief.
        kms.destroy_dek(&belief.subject_id).unwrap();
        store
            .test_execute(&format!(
                "UPDATE subject_keys SET shredded_at = '2026-01-01T00:00:00Z' \
                 WHERE subject_id = '{}'",
                belief.subject_id
            ))
            .unwrap();
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert_eq!(store.list_beliefs(&bank).unwrap().len(), 0);
    assert_eq!(shared_refs(&store, &belief.subject_id), NO_REFS);
    drop(store);
    let file = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    assert!(
        !file.contains(&belief.proposition),
        "no byte of the file holds the text"
    );
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn postgres_a_belief_erased_before_the_move_leaves_no_text_key_row() {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-erased");
    let belief = generated(&bank);
    {
        let store = PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap();
        released_belief(&store, &belief);
        store
            .erase_subject(&spec(&bank, &belief.subject_id, &unique("pg-req")))
            .unwrap();
        assert_ne!(shared_refs(&store, &belief.subject_id), NO_REFS);
    }

    let store = PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap();
    assert_eq!(shared_refs(&store, &belief.subject_id), NO_REFS);
    assert!(
        store
            .subject_is_shredded(&bank, &belief.subject_id)
            .unwrap()
    );
    assert!(store.create_belief(&belief, "agent").is_err());
}

/// The shared row decides only for a bank without a live row of its own.
fn an_own_key_keeps_its_beliefs<S: SlotStore>(open: &dyn Fn() -> S) {
    let (own, other, erased) = (unique("b-keeps"), unique("b-loses"), unique("b-erased"));
    let subject = unique("belief:someone");
    let kept = mk_belief(&unique("bel-kept"), &own, &subject);
    let store = open();
    give_own_key(&store, &own, &subject);
    store.create_belief(&kept, "agent").unwrap();
    let left = mk_belief(&unique("bel-left"), &other, &subject);
    released_belief(&store, &left);
    give_own_key(&store, &erased, &subject);
    let gone = mk_belief(&unique("bel-gone"), &erased, &subject);
    store.create_belief(&gone, "agent").unwrap();
    shred_own_key(&store, &erased, &subject);
    store.keys().destroy_dek(&subject).unwrap();
    shred_shared_key(&store, &subject);
    drop(store);

    let store = open();
    let read = store.get_belief(&own, &kept.id).unwrap().expect("belief");
    assert_eq!(read.proposition, kept.proposition);
    assert_eq!(store.list_beliefs(&other).unwrap().len(), 0);
    assert_eq!(store.list_beliefs(&erased).unwrap().len(), 0);
    let keyed = |id: &str| store.keys().dek_destroyed(&format!("belief:{id}"));
    assert!(!keyed(&kept.id).unwrap());
    assert!(keyed(&left.id).unwrap() && keyed(&gone.id).unwrap());
}

#[test]
fn an_erased_shared_key_leaves_the_beliefs_of_a_bank_with_its_own() {
    on_sqlite(|open| an_own_key_keeps_its_beliefs(open));
}

#[test]
fn postgres_an_erased_shared_key_leaves_the_beliefs_of_a_bank_with_its_own() {
    on_postgres(|open| an_own_key_keeps_its_beliefs(open));
}

/// A belief whose proposition is the id of another, erased belief is stored under the
/// subject of that belief. It goes with the erasure, and the subject stays refused.
fn a_proposition_that_is_an_erased_id_keeps_the_marker<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + SyncStore,
{
    let bank = unique("b-same");
    let erased = format!("belief:{}", unique("bel-erased"));
    let mut belief = generated(&bank);
    belief.proposition = erased.trim_start_matches("belief:").to_owned();
    belief.subject_id.clone_from(&erased);
    let store = open();
    released_belief(&store, &belief);
    shred_shared_key(&store, &erased);
    store.keys().destroy_dek(&erased).unwrap();
    drop(store);

    drop(open());
    let store = open();
    assert_eq!(store.list_beliefs(&bank).unwrap().len(), 0);
    assert!(store.keys().dek_destroyed(&erased).unwrap());
    assert!(store.subject_is_shredded(&bank, &erased).unwrap());
    assert_ne!(shared_refs(&store, &erased), NO_REFS);
}

#[test]
fn a_proposition_that_is_an_erased_belief_id_keeps_that_marker() {
    on_sqlite(|open| a_proposition_that_is_an_erased_id_keeps_the_marker(open));
}

#[test]
fn postgres_a_proposition_that_is_an_erased_belief_id_keeps_that_marker() {
    on_postgres(|open| a_proposition_that_is_an_erased_id_keeps_the_marker(open));
}

/// A belief an earlier erasure left goes at the open, and so does the reason of
/// its correction. A proposition can start like a belief id.
fn a_left_belief_goes_with_its_notes<S: SlotStore>(open: &dyn Fn() -> S) {
    for start in ["likes tea", "bel-canto"] {
        let bank = unique("b-left");
        let mut belief = generated(&bank);
        belief.proposition = unique(start);
        belief.subject_id = format!("belief:{}", belief.proposition);
        let store = open();
        released_belief(&store, &belief);
        store
            .correct_context(&bank, &belief.id, "corrected")
            .unwrap();
        store.sql(&as_released(&belief.subject_id));
        shred_shared_key(&store, &belief.subject_id);
        store.keys().destroy_dek(&belief.subject_id).unwrap();
        drop(store);

        let store = open();
        let ids = store.strings("SELECT id FROM beliefs WHERE bank_id = $1", &bank);
        assert_eq!(ids, NO_REFS, "{start}");
        let details = "SELECT detail_json FROM audit_events
             WHERE bank_id = $1 AND operation = 'correct'";
        let details = store.strings(details, &bank);
        assert_eq!(details.len(), 1, "{start}");
        assert!(details[0].contains("[erased]"), "{start}: {details:?}");
        assert!(!details[0].contains("a better value"), "{details:?}");
    }
}

#[test]
fn a_left_belief_goes_with_its_notes_at_open() {
    on_sqlite(|open| a_left_belief_goes_with_its_notes(open));
}

#[test]
fn postgres_a_left_belief_goes_with_its_notes_at_open() {
    on_postgres(|open| a_left_belief_goes_with_its_notes(open));
}
