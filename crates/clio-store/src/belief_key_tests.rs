// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite tests of the stored belief
//! identity key: a new belief stores a keyed digest and no proposition text, a
//! key stored as text by v0.2.3 is rewritten at open and still found, a lookup
//! creates no key material, and a lookup without the key fails while beliefs
//! exist.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::{DekProvider, LocalDevKms};
use crate::sqlite::SqliteStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::proposition_key;
use std::sync::Arc;

/// The identity column of one belief, read raw.
fn stored_key(store: &SqliteStore, id: &str) -> String {
    store
        .conn
        .lock()
        .expect("store lock")
        .query_row(
            "SELECT proposition_key FROM beliefs WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("belief row")
}

/// Put a belief's identity column back into the form v0.2.3 wrote: the
/// normalized proposition text. The `beliefs` table and its insert are
/// otherwise unchanged since v0.2.3, so this is that build's row.
fn write_as_v0_2_3(store: &SqliteStore, id: &str, proposition: &str) {
    store
        .conn
        .lock()
        .expect("store lock")
        .execute(
            "UPDATE beliefs SET proposition_key = ?1 WHERE id = ?2",
            rusqlite::params![proposition_key(proposition), id],
        )
        .expect("write the v0.2.3 form");
}

#[test]
fn a_new_belief_stores_a_keyed_identity_and_no_proposition_text() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let bank = unique("bank-bkey");
    let id = unique("bel-bkey");
    let belief = mk_belief(&id, &bank, &unique("subj-bkey"));
    store.create_belief(&belief, "agent").unwrap();

    let stored = stored_key(&store, &id);
    assert!(stored.starts_with("K1:"), "{stored}");
    assert!(!stored.contains("vegetarian"), "{stored}");
    let found = store
        .find_belief_by_proposition(&bank, &proposition_key("  user is LIKELY vegetarian "))
        .unwrap()
        .expect("found by its normalized proposition");
    assert_eq!(found.id, id);
}

#[test]
fn a_v0_2_3_text_key_is_rewritten_at_open_and_still_found() {
    let dir = scratch_dir("bkey-v023");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("bank-v023");
    let id = unique("bel-v023");
    let belief = mk_belief(&id, &bank, &unique("subj-v023"));
    {
        let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
        store.create_belief(&belief, "agent").unwrap();
        write_as_v0_2_3(&store, &id, &belief.proposition);
        assert_eq!(stored_key(&store, &id), "user is likely vegetarian");
    }

    let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
    let rewritten = stored_key(&store, &id);
    assert!(rewritten.starts_with("K1:"), "{rewritten}");
    let found = store
        .find_belief_by_proposition(&bank, &proposition_key(&belief.proposition))
        .unwrap()
        .expect("the rewritten belief is still found");
    assert_eq!(found.id, id);
    assert_eq!(found.proposition, belief.proposition);
    drop(store);

    let again = SqliteStore::open(&path, kms).unwrap();
    assert_eq!(
        stored_key(&again, &id),
        rewritten,
        "a second open changes nothing"
    );
    drop(again);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_lookup_and_an_open_create_no_key_material() {
    let kms = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>).unwrap();
    let missing = store
        .find_belief_by_proposition("bank", &proposition_key("never stored"))
        .unwrap();
    assert!(missing.is_none());
    assert!(kms.blind_index_key().is_err(), "no key was created");
}

#[test]
fn a_text_row_beside_its_keyed_twin_does_not_refuse_the_open() {
    let dir = scratch_dir("bkey-twin");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("bank-twin");
    let first = mk_belief(&unique("bel-twin"), &bank, &unique("subj-twin"));
    let mut second = mk_belief(&unique("bel-twin"), &bank, &first.subject_id);
    second.proposition = "another claim".into();
    {
        let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
        store.create_belief(&first, "agent").unwrap();
        store.create_belief(&second, "agent").unwrap();
        // What a v0.2.3 writer still running adds: the text key of a
        // proposition that is already stored under its digest.
        write_as_v0_2_3(&store, &second.id, &first.proposition);
    }
    let store = SqliteStore::open(&path, kms).expect("the store still opens");
    let found = store
        .find_belief_by_proposition(&bank, &proposition_key(&first.proposition))
        .unwrap()
        .expect("the rewritten belief");
    assert_eq!(found.id, first.id);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_open_waits_for_a_concurrent_writer_before_it_rewrites() {
    let dir = scratch_dir("bkey-busy");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let belief = mk_belief(
        &unique("bel-busy"),
        &unique("bank-busy"),
        &unique("subj-busy"),
    );
    {
        let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
        store.create_belief(&belief, "agent").unwrap();
        write_as_v0_2_3(&store, &belief.id, &belief.proposition);
    }
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        writer.execute_batch("COMMIT").unwrap();
    });
    let store = SqliteStore::open(&path, kms).expect("the open waits for the writer");
    release.join().unwrap();
    assert!(stored_key(&store, &belief.id).starts_with("K1:"));
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_lookup_without_the_key_fails_while_beliefs_exist() {
    let dir = scratch_dir("bkey-nokey");
    let path = dir.join("clio.db");
    let bank = unique("bank-nokey");
    let belief = mk_belief(&unique("bel-nokey"), &bank, &unique("subj-nokey"));
    {
        let store = SqliteStore::open(&path, Arc::new(LocalDevKms::new())).unwrap();
        store.create_belief(&belief, "agent").unwrap();
    }
    // Another key store: it holds no blind-index key for these rows.
    let store = SqliteStore::open(&path, Arc::new(LocalDevKms::new())).unwrap();
    let outcome = store.find_belief_by_proposition(&bank, &proposition_key(&belief.proposition));
    assert!(outcome.is_err(), "a lost key must not read as no belief");
    // The key is store-wide: an empty bank must not mint a second one.
    let other_bank = store.find_belief_by_proposition(&unique("bank-empty"), "anything");
    assert!(other_bank.is_err(), "an empty bank of that store fails too");
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}
