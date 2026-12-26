// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of a belief lookup that runs while
//! the first write of a new store lands, on SQLite and Postgres.
//!
//! ## Owns
//! - `FirstWriteWindow`, the key provider that queues one write behind the
//!   first read of the blind-index key
//! - The lookup scenario both backends run
//!
//! ## Does not own
//! - The stored form of the identity key (`belief_key_tests`,
//!   `belief_key_pg_tests`)
//! - The create-or-append flow above the lookup (`clio-belief`)
//!
//! ## Boundary
//!
//! Changes to how a lookup reads the key should normally require changes here.
//! Changes to belief SQL should not.
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::{AmError, proposition_key};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

type Write = Box<dyn FnOnce() + Send>;

/// The local key provider with one write queued behind the first read of the
/// blind-index key: that reader gets the answer from before the write.
struct FirstWriteWindow {
    inner: Arc<dyn DekProvider>,
    write: Mutex<Option<Write>>,
}

impl DekProvider for FirstWriteWindow {
    fn blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        let before = self.inner.blind_index_key();
        let queued = self.write.lock().expect("queued write").take();
        if let Some(write) = queued {
            write();
        }
        before
    }

    fn ensure_blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.ensure_blind_index_key()
    }

    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }

    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }

    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }

    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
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
        self.inner.decrypt(field, row_id, envelope)
    }

    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }

    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

/// Look a proposition up on a new store while a second writer stores the first
/// belief between the lookup's key read and its check for any belief.
fn assert_a_racing_first_write_is_found<S: BeliefStore + 'static>(
    open: impl Fn(Arc<dyn DekProvider>) -> S,
) {
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let window = Arc::new(FirstWriteWindow {
        inner: Arc::clone(&kms),
        write: Mutex::new(None),
    });
    let writer = open(kms);
    let reader = open(Arc::clone(&window) as Arc<dyn DekProvider>);
    let bank = unique("bank-first");
    let belief = mk_belief(&unique("bel-first"), &bank, &unique("subj-first"));
    let (id, claim) = (belief.id.clone(), proposition_key(&belief.proposition));
    *window.write.lock().expect("queued write") = Some(Box::new(move || {
        writer.create_belief(&belief, "agent").expect("first write");
    }));

    let found = reader
        .find_belief_by_proposition(&bank, &claim)
        .expect("a first write that lands during a lookup is not a lost key")
        .expect("the belief of the first write");
    assert_eq!(found.id, id);
}

#[test]
fn a_lookup_racing_the_first_write_finds_its_belief() {
    let dir = scratch_dir("bkey-first");
    let path = dir.join("clio.db");
    assert_a_racing_first_write_is_found(|kms| SqliteStore::open(&path, kms).unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn postgres_a_lookup_racing_the_first_write_finds_its_belief() {
    let _guard = crate::lock_pg_test();
    let schema = crate::ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    assert_a_racing_first_write_is_found(|kms| PostgresStore::open(schema.url(), kms).unwrap());
}
