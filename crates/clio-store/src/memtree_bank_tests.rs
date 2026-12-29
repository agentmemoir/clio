// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving how a change of a tree is stored and a
//! bank is read back, on SQLite and Postgres.
//!
//! ## Owns
//! - The count a commit compares and raises, and that it stores all its nodes or
//!   none
//! - The sealed form of the gists a commit stores, opened again by a read
//! - A commit that waits for another one of its bank
//!
//! ## Does not own
//! - What an erasure does to the count and the rows (`memtree_erasures_tests`)
//!
//! ## Boundary
//!
//! A new rule for storing a change of a tree should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::local_kms;
use crate::memtree_erasures::{MemTreeErasureStore, RAISE, count_key};
use crate::memtree_model::MemTreeNodeRecord;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroizing;

fn node(bank: &str, id: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: format!("{bank}:{id}"),
        bank_id: bank.into(),
        parent_id: None,
        item_id: None,
        depth: 1,
        interval_start: "100".into(),
        interval_end: "100".into(),
        child_ids: vec![],
        summary_gist: Some("a text".into()),
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "100".into(),
        updated_at: "100".into(),
    }
}

/// The count of `bank`, and the ids and texts of its nodes.
fn read(store: &impl MemTreeErasureStore, bank: &str) -> (i64, Vec<(String, Option<String>)>) {
    let (count, rows) = store.memtree_rows(bank).unwrap();
    let mut rows: Vec<_> = rows.into_iter().map(|n| (n.id, n.summary_gist)).collect();
    rows.sort();
    (count, rows)
}

fn check_commit(store: &(impl SlotStore + MemTreeErasureStore)) {
    let bank = unique("b-commit");
    let nodes = [node(&bank, "a"), node(&bank, "b")];
    let commit = |seen| store.commit_memtree_rows(&bank, &nodes, seen, &[]).unwrap();
    assert_eq!(read(store, &bank), (0, vec![]));

    assert!(!commit(1), "the bank records another count");
    assert_eq!(read(store, &bank), (0, vec![]));

    assert!(commit(0));
    let stored = |id: &str| (format!("{bank}:{id}"), Some("a text".to_owned()));
    let both = (1, vec![stored("a"), stored("b")]);
    assert_eq!(read(store, &bank), both);
    let raw = store.strings(
        "SELECT summary_gist FROM memtree_nodes WHERE bank_id = $1",
        &bank,
    );
    assert_eq!(raw.len(), 2);
    assert!(raw.iter().all(|gist| !gist.contains("a text")), "{raw:?}");

    let foreign = node(&unique("b-foreign"), "d");
    let error = store
        .commit_memtree_rows(&bank, &[node(&bank, "c"), foreign], 1, &[])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(
        read(store, &bank),
        both,
        "the first node is not stored either"
    );
}

/// A key store that cannot open anything while armed.
#[derive(Debug, Default)]
struct LockedKms {
    inner: LocalDevKms,
    tag_locked: AtomicBool,
    slot_locked: AtomicBool,
}

fn refused(locked: &AtomicBool) -> Result<(), AmError> {
    if locked.load(Ordering::Relaxed) {
        return Err(AmError::new(ErrorCode::Internal, "key store is locked"));
    }
    Ok(())
}

impl DekProvider for LockedKms {
    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }
    fn blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.ensure_blind_index_key()
    }
    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
        refused(&self.tag_locked)?;
        self.inner.bank_slot_tag()
    }
    fn ensure_bank_slot_tag(&self) -> Result<String, AmError> {
        self.inner.ensure_bank_slot_tag()
    }
    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        refused(&self.slot_locked)?;
        self.inner.decrypt(field, row_id, envelope)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

#[test]
fn a_locked_key_store_fails_the_read_of_a_tree() {
    let kms = Arc::new(LockedKms::default());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms) as _).unwrap();
    let bank = unique("b-locked");
    assert!(
        store
            .commit_memtree_rows(&bank, &[node(&bank, "a")], 0, &[])
            .unwrap()
    );
    for locked in [&kms.tag_locked, &kms.slot_locked] {
        locked.store(true, Ordering::Relaxed);
        let error = store.memtree_rows(&bank).unwrap_err();
        assert_eq!(error.code, ErrorCode::Internal);
        locked.store(false, Ordering::Relaxed);
    }
    // A gist whose key is destroyed reads as no text.
    kms.destroy_dek(&crate::bank_slot(kms.as_ref(), &bank).unwrap())
        .unwrap();
    assert_eq!(read(&store, &bank).1, [(format!("{bank}:a"), None)]);
}

#[test]
fn sqlite_a_commit_stores_all_nodes_at_the_count_it_names() {
    check_commit(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_commit_stores_all_nodes_at_the_count_it_names() {
    let (_guard, store) = pg_store();
    check_commit(&store);
}

#[test]
fn postgres_a_commit_waits_for_another_one_of_its_bank() {
    let (_guard, store) = pg_store();
    let bank = unique("b-commit-wait");
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    tx.execute(RAISE, &[&count_key(&bank)]).unwrap();
    std::thread::scope(|scope| {
        let commit = scope.spawn(|| store.commit_memtree_rows(&bank, &[node(&bank, "a")], 0, &[]));
        let waited = is_waited_for(holder, || commit.is_finished());
        tx.commit().unwrap();
        assert!(
            !commit.join().unwrap().unwrap(),
            "the other change came first"
        );
        assert!(waited, "the commit did not wait for the other change");
    });
    assert_eq!(read(&store, &bank), (1, vec![]));
}
