// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for a node on either backend whose banks have key
//! rows of their own for one subject, for the tests that ask which bank an
//! erased marker or a denial reaches.
//!
//! ## Owns
//! - [`Node`] and its two forms, `on_sqlite` and `on_postgres`
//! - The key rows a bank and the shared slot can have
//! - Applying a change, and the dead letters it leaves
//!
//! ## Does not own
//! - The changes themselves (`copy_owner_fixtures`)
//! - What a marker or a denial must do (`apply_bank_marker_tests`,
//!   `denial_slot_tests`)
//!
//! ## Boundary
//!
//! A new state of a key row should normally be added here.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::apply_freshness::test_engine;
use crate::apply::{ApplyEngine, ApplyOutcome, apply_mutation};
use crate::apply_fixtures::fixture;
use crate::copy_owner_fixtures::{STAMP, Subject};
use crate::credential_fixtures::secret;
use crate::protocol::SyncMutation;
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    DeadLetterStatus, DekProvider, LocalDevKms, PostgresStore, ScopedSchema, Store, SyncStore,
    subject_bank_slot,
};
use std::sync::Arc;

/// The key row a bank has for a subject.
#[derive(Clone, Copy)]
pub(crate) enum OwnRow {
    /// The bank uses the shared slot.
    None,
    Live,
    /// Marked erased. Its key stays, so only the marker can refuse a change.
    Erased,
}

/// One store under test.
pub(crate) struct Node<'a> {
    pub(crate) store: &'a dyn Store,
    pub(crate) sync: &'a dyn SyncStore,
    kms: &'a dyn DekProvider,
    sql: &'a dyn Fn(&str),
}

impl Node<'_> {
    /// `subject` in a new bank that has the key row `row` for it.
    pub(crate) fn bank(&self, subject: &str, row: OwnRow) -> Subject {
        let bank = secret("bank");
        if matches!(row, OwnRow::None) {
            (self.sql)(&on_shared_slot(&[&bank], subject));
        } else {
            let slot = subject_bank_slot(self.kms, &bank, subject).expect("slot");
            (self.sql)(&format!(
                "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
                 VALUES ('{bank}', '{subject}', '{slot}', 'unset', 't0')"
            ));
        }
        let seeded = Subject::seed_as(self.store, bank, subject.to_owned());
        if matches!(row, OwnRow::Erased) {
            self.erase_own_row(&seeded);
        }
        seeded
    }

    /// Destroy the key of `slot`.
    pub(crate) fn destroy_key(&self, slot: &str) {
        self.kms.destroy_dek(slot).expect("destroy the key");
    }

    /// Mark the row the bank of `subject` has for it erased.
    pub(crate) fn erase_own_row(&self, subject: &Subject) {
        (self.sql)(&format!(
            "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
             WHERE bank_id = '{}' AND subject_id = '{}'",
            subject.bank, subject.id
        ));
    }

    /// Mark the shared row of `subject` erased, and the row of each bank on it.
    pub(crate) fn erase_shared_row(&self, subject: &str) {
        (self.sql)(&format!(
            "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
             WHERE slot = '{subject}'"
        ));
        (self.sql)(&format!(
            "INSERT INTO subject_keys (subject_id, dek_ref, status, shredded_at, created_at, store_format)
             VALUES ('{subject}', 'gone', 'shredded', 't1', 't0', 2)
             ON CONFLICT (subject_id) DO UPDATE SET status = 'shredded', shredded_at = 't1'"
        ));
    }

    pub(crate) fn engine(&self) -> ApplyEngine<'_> {
        test_engine(self.store, self.sync, "node-1", Some(self.kms), STAMP)
    }

    pub(crate) fn apply(&self, m: &SyncMutation) -> ApplyOutcome {
        let envelope = serde_json::to_string(m).expect("envelope");
        apply_mutation(&self.engine(), m, &envelope).expect("apply")
    }

    /// The envelope of each open dead letter of `bank`.
    pub(crate) fn dead_letters(&self, bank: &str) -> Vec<String> {
        self.sync
            .dead_letter_list(bank, DeadLetterStatus::Open, 50)
            .expect("dead letters")
            .into_iter()
            .map(|row| row.envelope_json)
            .collect()
    }
}

pub(crate) fn on_sqlite(scenario: impl FnOnce(&Node<'_>)) {
    let (store, kms) = fixture();
    scenario(&Node {
        store: store.as_ref(),
        sync: store.as_ref(),
        kms: kms.as_ref(),
        sql: &|statement| store.test_execute(statement).expect("sqlite statement"),
    });
}

/// The PostgreSQL form, in a private schema: a triple is not looked up in a
/// database whose beliefs this key store did not seal.
pub(crate) fn on_postgres(scenario: impl FnOnce(&Node<'_>)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    scenario(&Node {
        store: &store,
        sync: &store,
        kms: kms.as_ref(),
        sql: &|statement| schema.execute(statement).expect("postgres statement"),
    });
}
