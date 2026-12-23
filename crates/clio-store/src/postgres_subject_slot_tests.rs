// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving on PostgreSQL what the SQLite slot
//! and guard scenarios prove.
//!
//! ## Owns
//! - The PostgreSQL form of `SlotStore`
//! - `on_postgres`, which runs a scenario that opens the database again
//! - One run of each scenario of `subject_slot_tests` and
//!   `subject_slot_guard_tests`
//! - The checks of an erased subject that only PostgreSQL has: the resolver
//!   refuses the pair, and a write refused by the shared row makes no key
//!
//! ## Does not own
//! - The scenarios and their assertions (those modules)
//! - Lock behaviour (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! A scenario added for one backend should normally add a run here.
//!
//! Test-only. Never compiled into production builds.

use super::{record_subject_key_postgres, subject_is_shredded_postgres_tx, subject_slot_postgres};
use crate::dek::{DekProvider, LocalDevKms};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, semantic, shred_own_key, shred_shared_key,
};
use crate::subject_slot::subject_slot_guard_tests as guards;
use crate::subject_slot::subject_slot_tests as slots;
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode};
use std::sync::Arc;

impl SlotStore for PostgresStore {
    fn keys(&self) -> &dyn DekProvider {
        self.kms().as_ref()
    }

    fn sql(&self, statement: &str) {
        self.test_execute(statement).unwrap();
    }

    fn strings(&self, query: &str, param: &str) -> Vec<String> {
        self.with_client(|client| {
            let rows = client.query(query, &[&param]).am("test query")?;
            Ok(rows.iter().map(|row| row.get(0)).collect())
        })
        .unwrap()
    }

    fn correct_context(&self, bank: &str, belief_id: &str, text: &str) -> Result<(), AmError> {
        self.correct_belief_context(bank, belief_id, text, "a better value", "agent")
    }

    fn record_key(&self, bank: &str, subject: &str, dek_ref: &str) -> Result<(), AmError> {
        self.with_client(|client| {
            let mut tx = client.transaction().am("test begin")?;
            let recorded = record_subject_key_postgres(&mut tx, bank, subject, dek_ref, "t2");
            tx.commit().am("test commit")?;
            recorded
        })
    }

    fn erased(&self, bank: &str, subject: &str) -> bool {
        self.with_client(|client| {
            let mut tx = client.transaction().am("test begin")?;
            subject_is_shredded_postgres_tx(&mut tx, bank, subject)
        })
        .unwrap()
    }
}

/// The PostgreSQL form of `on_sqlite`. The run holds the shared-database test
/// lock.
pub(crate) fn on_postgres(scenario: impl FnOnce(&dyn Fn() -> PostgresStore)) {
    let _guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    scenario(&|| PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap());
}

/// Each run holds the shared-database test lock while its scenario runs.
fn run(scenario: fn(&PostgresStore)) {
    let (_guard, store) = pg_store();
    scenario(&store);
}

#[test]
fn a_bank_without_its_own_key_uses_the_shared_slot_and_row() {
    run(slots::shared_slot_without_an_own_key);
}

#[test]
fn a_bank_with_its_own_key_seals_every_write_under_it() {
    run(slots::own_slot_seals_every_write);
}

#[test]
fn an_erased_own_key_refuses_every_write_of_that_bank_only() {
    run(slots::an_erased_own_key_refuses_its_bank);
}

#[test]
fn a_write_refused_for_an_erased_pair_leaves_no_key() {
    run(slots::a_write_refused_for_an_erased_pair_makes_no_key);
}

/// The shared row is marked and the key store holds no slot for the subject,
/// as after a change of key store.
fn a_write_refused_by_the_shared_row_makes_no_key(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-unkeyed"), unique("s-unkeyed"));
    shred_shared_key(store, &subject);
    let refused = store.create_memory_item(&semantic(&bank, &subject, "late"), "agent");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
    assert!(!store.keys().dek_held(&subject).unwrap(), "a key was made");
}

#[test]
fn a_write_refused_for_a_marked_shared_row_leaves_no_key() {
    run(a_write_refused_by_the_shared_row_makes_no_key);
}

#[test]
fn the_resolver_refuses_an_erased_pair() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-resolver"), unique("s-resolver"));
    give_own_key(&store, &bank, &subject);
    shred_own_key(&store, &bank, &subject);
    let refused = store.with_client(|client| {
        let mut tx = client.transaction().am("test begin")?;
        subject_slot_postgres(&mut tx, &bank, &subject)
    });
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
}

#[test]
fn a_marked_shared_row_stops_every_write_of_a_bank_without_its_own() {
    run(slots::a_marked_shared_row_stops_every_write);
}

#[test]
fn an_erased_shared_key_does_not_stop_a_bank_with_its_own() {
    run(slots::an_erased_shared_key_spares_an_own_key);
}

#[test]
fn a_new_projection_keeps_the_slot_of_the_bank() {
    run(slots::a_new_projection_keeps_the_slot);
}

#[test]
fn a_discard_does_not_flag_a_unit_of_an_erased_subject() {
    run(slots::a_discard_leaves_an_erased_unit);
}

#[test]
fn an_erased_own_key_refuses_guarded_writes_of_that_bank_only() {
    run(guards::an_erased_own_key_refuses_its_guarded_writes);
}

#[test]
fn an_erased_shared_key_does_not_refuse_guarded_writes_of_a_live_own_key() {
    run(guards::an_erased_shared_key_spares_guarded_writes);
}

#[test]
fn a_copy_owner_is_judged_in_the_bank_of_the_copy() {
    run(guards::a_copy_owner_is_judged_in_its_bank);
}

#[test]
fn the_key_row_write_refuses_a_shredded_row_of_the_pair() {
    run(guards::the_key_row_write_refuses_a_shredded_pair_row);
}

#[test]
fn a_key_ref_goes_to_the_row_the_bank_uses() {
    run(guards::a_key_ref_goes_to_the_bank_row);
}
