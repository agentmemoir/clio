// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a distilled-unit write built from an erased item
//! stores nothing, and that a stored one is found by a later erasure, on both
//! backends.
//!
//! ## Owns
//! - The refused commit and the refused revision after an erasure of a source
//! - The refused commit from a source that is itself purged
//! - The accepted write whose source has no stored row
//! - The edges a unit write stores, and the units an erasure finds by them or
//!   by the unit records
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
use crate::distilled_evidence::EvidenceEntry;
use crate::distilled_unit::DistilledUnitRecord;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::erase_test_support::{local_kms, purged_derivative, seed_hub, spec};
use crate::ops_store::OpsStore;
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
    let prior = &store.audit_trail(&bank, &stored.id).unwrap().revisions[0];
    assert_eq!(prior.tx_until, None, "the refused revision closes nothing");
}

fn check_purged_source(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-source-purged");
    let source = purged_derivative(store, &bank);
    let (item, record) = unit_of(store, &bank, &source.id);
    let wrote = store.commit_distilled_unit(&item, &record, "agent");
    assert_refused(store, &item, wrote);
}

/// The items the stored edges of `unit` name, with the weight of each.
fn cited(store: &dyn Store, bank: &str, unit: &str) -> Vec<(String, f64)> {
    let edges = store.list_assoc_edges(bank, Some(unit)).unwrap();
    let mut cited: Vec<_> = edges
        .into_iter()
        .filter(|edge| edge.source_id == unit)
        .map(|edge| (edge.target_id, edge.weight))
        .collect();
    cited.sort_by(|a, b| a.0.cmp(&b.0));
    cited
}

fn check_stored_edges(store: &(impl Store + OpsStore)) {
    let bank = unique("b-unit-edges");
    let source = seed_hub(store, &bank, &unique("s-source"));
    let (item, mut record) = unit_of(store, &bank, &source);
    let mut expected = vec![(record.hub_id.clone(), 1.0), (source, 0.5)];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    store
        .commit_distilled_unit(&item, &record, "agent")
        .unwrap();
    assert_eq!(cited(store, &bank, &item.id), expected);

    record.revision = 2;
    record.distilled_at = LATER.to_owned();
    let mut next = item.clone();
    next.id = record.current_revision_item_id();
    store
        .revise_distilled_unit(&record, &next, "agent")
        .unwrap();
    assert_eq!(cited(store, &bank, &next.id), expected);
    assert_eq!(store.drop_orphan_assoc_edges(&bank).unwrap(), 0);

    // The unit this revision replaces was never stored, so the write fails
    // after its sources were accepted.
    let mut lost = record;
    lost.item_id = format!("{}-lost", item.id);
    next.id = lost.current_revision_item_id();
    store
        .revise_distilled_unit(&lost, &next, "agent")
        .unwrap_err();
    assert_eq!(cited(store, &bank, &next.id), [], "a failed write");
}

/// Three units in a chain: the first quotes `source`, each other one quotes the
/// unit before it, and all quote `kept`.
fn chain(store: &dyn Store, bank: &str, source: &str, kept: &str) -> Vec<MemoryItem> {
    let mut quoted = source.to_owned();
    let mut units = Vec::new();
    for _ in 0..3 {
        let (item, mut record) = unit_of(store, bank, &quoted);
        record.source_ids.push(kept.to_owned());
        store
            .commit_distilled_unit(&item, &record, "agent")
            .unwrap();
        quoted.clone_from(&item.id);
        units.push(item);
    }
    units
}

fn is_readable(store: &dyn Store, bank: &str, id: &str) -> bool {
    store.get_memory_item(bank, id).is_ok_and(|i| i.is_some())
}

fn check_chain(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-unit-chain");
    let subject = unique("s-source");
    let source = seed_hub(store, &bank, &subject);
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    let units = chain(store, &bank, &source, &kept);
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    for (level, unit) in units.iter().enumerate() {
        assert!(!is_readable(store, &bank, &unit.id), "unit {level}");
    }
    assert_eq!(outcome.derived_items_purged, units.len());
    assert!(is_readable(store, &bank, &kept), "the other source");
}

fn check_erased_unit(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-unit-erased");
    let source = seed_hub(store, &bank, &unique("s-source"));
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    let units = chain(store, &bank, &source, &kept);
    store
        .erase_subject(&spec(&bank, &units[1].subject_id, &unique("req")))
        .unwrap();
    let readable = |id: &str| is_readable(store, &bank, id);
    assert!(
        !readable(&units[2].id),
        "the unit that quotes the erased one"
    );
    for id in [&units[0].id, &source, &kept] {
        assert!(readable(id), "an item the erased unit quotes: {id}");
    }
}

/// Delete every edge of the bank. Clio 0.3.2 stored the edges of a unit after
/// the unit, one by one, so a stopped run left a unit without them.
fn drop_edges(store: &dyn Store, bank: &str) {
    for edge in store.list_assoc_edges(bank, None).unwrap() {
        store.delete_assoc_edge(bank, &edge.id).unwrap();
    }
}

fn check_missing_edges(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-unit-edgeless");
    let subject = unique("s-source");
    let source = seed_hub(store, &bank, &subject);
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    let units = chain(store, &bank, &source, &kept);
    let (other, other_record) = unit_of(store, &bank, &kept);
    store
        .commit_distilled_unit(&other, &other_record, "agent")
        .unwrap();
    drop_edges(store, &bank);
    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    for (level, unit) in units.iter().enumerate() {
        assert!(!is_readable(store, &bank, &unit.id), "unit {level}");
    }
    assert_eq!(outcome.derived_items_purged, units.len());
    for id in [&kept, &other.id] {
        assert!(is_readable(store, &bank, id), "not built from it: {id}");
    }
}

/// A source the current claim set no longer names: a discard removed it, or a
/// revision replaced the one that quoted it.
fn check_former_source(store: &(impl Store + ComplianceStore)) {
    for discarded in [true, false] {
        let bank = unique("b-unit-former");
        let subject = unique("s-source");
        let source = seed_hub(store, &bank, &subject);
        let (item, mut record) = unit_of(store, &bank, &source);
        let entry = EvidenceEntry::new(source.clone(), None::<String>).unwrap();
        record.record_evidence(vec![entry], LATER);
        store
            .commit_distilled_unit(&item, &record, "agent")
            .unwrap();
        if discarded {
            store
                .discard_item(&bank, &source, "wrong", LATER, "agent")
                .unwrap();
        } else {
            record.source_ids.clear();
            record.revision = 2;
            record.distilled_at = LATER.to_owned();
            let mut next = item.clone();
            next.id = record.current_revision_item_id();
            store
                .revise_distilled_unit(&record, &next, "agent")
                .unwrap();
        }
        drop_edges(store, &bank);
        store
            .erase_subject(&spec(&bank, &subject, &unique("req")))
            .unwrap();
        assert!(
            !is_readable(store, &bank, &item.id),
            "discarded: {discarded}"
        );
    }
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

#[test]
fn sqlite_unit_write_stores_the_edges_of_its_sources() {
    check_stored_edges(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_unit_write_stores_the_edges_of_its_sources() {
    let (_guard, store) = pg_store();
    check_stored_edges(&store);
}

#[test]
fn sqlite_erasure_purges_the_units_built_from_a_unit() {
    check_chain(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_erasure_purges_the_units_built_from_a_unit() {
    let (_guard, store) = pg_store();
    check_chain(&store);
}

#[test]
fn sqlite_erasure_of_a_unit_keeps_the_items_it_quotes() {
    check_erased_unit(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_erasure_of_a_unit_keeps_the_items_it_quotes() {
    let (_guard, store) = pg_store();
    check_erased_unit(&store);
}

#[test]
fn sqlite_erasure_purges_units_whose_edges_are_missing() {
    check_missing_edges(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_erasure_purges_units_whose_edges_are_missing() {
    let (_guard, store) = pg_store();
    check_missing_edges(&store);
}

#[test]
fn sqlite_erasure_purges_a_unit_that_no_longer_names_the_source() {
    check_former_source(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_erasure_purges_a_unit_that_no_longer_names_the_source() {
    let (_guard, store) = pg_store();
    check_former_source(&store);
}
