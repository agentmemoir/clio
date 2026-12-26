// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a distilled-unit write built from an erased item
//! stores nothing, on both backends.
//!
//! ## Owns
//! - The refused commit and the refused revision after an erasure of a source
//! - The refused commit from a source that is itself purged
//! - The accepted write whose source has no stored row
//!
//! ## Does not own
//! - An erasure that runs at the same time (`postgres_distilled_unit_lock_tests`)
//! - What an accepted write stores (`distilled_unit_tests`)
//!
//! ## Boundary
//!
//! Changes to which stored items can stop a unit write should normally update
//! tests here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::distilled_unit::DistilledUnitRecord;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::erase_test_support::{local_kms, purged_derivative, seed_hub, spec};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::LATER;
use crate::test_unique::unique;
use clio_types::{ErrorCode, MemoryItem};

/// A unit of a stored hub that quotes `source`, not yet written.
fn unit_of(store: &dyn Store, bank: &str, source: &str) -> (MemoryItem, DistilledUnitRecord) {
    let hub_subject = unique("s-hub");
    let hub = seed_hub(store, bank, &hub_subject);
    let id = format!("hub-distill:{bank}:{hub}");
    let item = hub_item(bank, &id, &hub_subject, &hub, &[source]);
    (item, record(bank, &id, &hub, &[source.to_owned()]))
}

/// The write of `item` was refused for an erased source and left no row.
fn assert_refused(store: &dyn Store, item: &MemoryItem, wrote: Result<(), clio_types::AmError>) {
    assert_eq!(wrote.unwrap_err().code, ErrorCode::ErasedSubject);
    let stored = store.get_memory_item(&item.bank_id, &item.id).unwrap();
    assert!(stored.is_none(), "the refused unit is not stored");
}

fn check_erased_sources(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-source-guard");
    let subject = unique("s-source");
    let source = seed_hub(store, &bank, &subject);
    let (first, first_record) = unit_of(store, &bank, &source);
    let (stored, stored_record) = unit_of(store, &bank, &source);
    store
        .commit_distilled_unit(&stored, &stored_record, "agent")
        .unwrap();
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    let wrote = store.commit_distilled_unit(&first, &first_record, "agent");
    assert_refused(store, &first, wrote);
    let unit = store.get_distilled_unit(&bank, &first.id).unwrap();
    assert!(unit.is_none(), "the refused unit has no record");

    let mut next_record = stored_record;
    next_record.revision = 2;
    next_record.distilled_at = LATER.to_owned();
    let mut next = stored.clone();
    next.id = next_record.current_revision_item_id();
    let wrote = store.revise_distilled_unit(&next_record, &next, "agent");
    assert_refused(store, &next, wrote);
    let prior = store.get_memory_item(&bank, &stored.id).unwrap().unwrap();
    assert_eq!(prior.tx_until, None, "the refused revision closes nothing");
}

fn check_purged_source(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-source-purged");
    let source = purged_derivative(store, &bank);
    let (item, record) = unit_of(store, &bank, &source.id);
    let wrote = store.commit_distilled_unit(&item, &record, "agent");
    assert_refused(store, &item, wrote);
}

fn check_missing_source(store: &dyn Store) {
    let bank = unique("b-source-missing");
    let (item, record) = unit_of(store, &bank, &unique("no-such-item"));
    store
        .commit_distilled_unit(&item, &record, "agent")
        .unwrap();
}

fn pg_store() -> (crate::PgTestGuard, PostgresStore) {
    let guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    (guard, store)
}

#[test]
fn sqlite_unit_write_from_an_erased_source_is_refused() {
    check_erased_sources(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_unit_write_from_an_erased_source_is_refused() {
    let (_guard, store) = pg_store();
    check_erased_sources(&store);
}

#[test]
fn sqlite_unit_write_from_a_purged_source_is_refused() {
    check_purged_source(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_unit_write_from_a_purged_source_is_refused() {
    let (_guard, store) = pg_store();
    check_purged_source(&store);
}

#[test]
fn sqlite_unit_write_with_a_source_that_has_no_row_is_kept() {
    check_missing_source(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_unit_write_with_a_source_that_has_no_row_is_kept() {
    let (_guard, store) = pg_store();
    check_missing_source(&store);
}
