// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which derived items an erasure finds
//! through the stored rows, on either backend.
//!
//! ## Owns
//! - Corrected copies of a derived item
//! - Units whose stored record does not decode
//! - A correction that waits for an erasure of its bank
//!
//! ## Does not own
//! - The rule over rows already read (`distilled_referrers`)
//! - Units found through their edges and records (`distilled_source_guard_tests`)
//!
//! ## Boundary
//!
//! A new kind of row that ties an item to its source should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::audit_model::CorrectionSpec;
use crate::compliance_store::ComplianceStore;
use crate::distilled_source_guard::lock_unit_writes;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::erase_test_support::{link_hub, local_kms, seed_hub, spec};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, SlotStore};
use crate::test_unique::unique;
use clio_types::ErrorCode;

/// The correction of `prior` with the content it has now.
fn correction(store: &dyn Store, bank: &str, prior: &str) -> CorrectionSpec {
    let mut new_item = store.get_memory_item(bank, prior).unwrap().unwrap();
    new_item.id = unique("item-corrected");
    CorrectionSpec {
        bank_id: bank.to_owned(),
        prior_item_id: prior.to_owned(),
        new_item,
        reason: "wording".to_owned(),
        actor: "tester".to_owned(),
        timestamp: LATER.to_owned(),
    }
}

/// Correct `prior` and give the id of the copy.
fn correct(store: &dyn Store, bank: &str, prior: &str) -> String {
    let spec = correction(store, bank, prior);
    store.correct_item(&spec).unwrap();
    spec.new_item.id
}

fn is_readable(store: &dyn Store, bank: &str, id: &str) -> bool {
    store.get_memory_item(bank, id).is_ok_and(|i| i.is_some())
}

fn check_corrected_copies(store: &(impl Store + ComplianceStore)) {
    let bank = unique("b-corrected");
    let subject = unique("s-source");
    let source = seed_hub(store, &bank, &subject);
    let derived = seed_hub(store, &bank, &unique("s-derived"));
    link_hub(store, &bank, &derived, &source);
    let copy = correct(store, &bank, &derived);
    let second_copy = correct(store, &bank, &copy);
    let other = seed_hub(store, &bank, &unique("s-other"));
    let other_copy = correct(store, &bank, &other);

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    for id in [&derived, &copy, &second_copy] {
        assert!(
            !is_readable(store, &bank, id),
            "built from the source: {id}"
        );
    }
    assert_eq!(outcome.derived_items_purged, 3);
    assert!(
        is_readable(store, &bank, &other_copy),
        "another item's copy"
    );
}

fn check_undecodable_record(store: &(impl SlotStore + ComplianceStore)) {
    let bank = unique("b-undecodable");
    let subject = unique("s-source");
    let source = seed_hub(store, &bank, &subject);
    let kept = seed_hub(store, &bank, &unique("s-kept"));
    let [broken, intact] = ["broken", "intact"].map(|case| {
        let hub_subject = unique("s-hub");
        let hub = seed_hub(store, &bank, &hub_subject);
        let id = format!("hub-distill:{bank}:{case}");
        let item = hub_item(&bank, &id, &hub_subject, &hub, &[&kept]);
        let record = record(&bank, &id, &hub, std::slice::from_ref(&kept));
        store
            .commit_distilled_unit(&item, &record, "agent")
            .unwrap();
        id
    });
    store.sql(&format!(
        "UPDATE distilled_units SET source_ids_json = 'not json' WHERE item_id = '{broken}'"
    ));

    let outcome = store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("one unit record does not stop an erasure");

    assert!(!is_readable(store, &bank, &source), "the erased item");
    assert!(
        !is_readable(store, &bank, &broken),
        "its sources are unknown"
    );
    assert_eq!(outcome.derived_items_purged, 1);
    assert!(is_readable(store, &bank, &intact), "built from a kept item");
}

/// A discard removes the item from the units it reads and leaves a unit record it
/// cannot read as it is.
fn check_undecodable_discard(store: &(impl SlotStore + ComplianceStore)) {
    let bank = unique("b-undecodable");
    let source = seed_hub(store, &bank, &unique("s-source"));
    let [broken, intact] = ["broken", "intact"].map(|case| {
        let hub_subject = unique("s-hub");
        let hub = seed_hub(store, &bank, &hub_subject);
        let id = format!("hub-distill:{bank}:{case}");
        let item = hub_item(&bank, &id, &hub_subject, &hub, &[&source]);
        let record = record(&bank, &id, &hub, std::slice::from_ref(&source));
        store
            .commit_distilled_unit(&item, &record, "agent")
            .unwrap();
        id
    });
    store.sql(&format!(
        "UPDATE distilled_units SET source_ids_json = 'not json' WHERE item_id = '{broken}'"
    ));

    store
        .discard_item(&bank, &source, "wrong", LATER, "agent")
        .expect("one unit record does not stop a discard");

    let kept = store.get_distilled_unit(&bank, &intact).unwrap().unwrap();
    assert!(!kept.source_ids.contains(&source), "{kept:?}");
    assert!(kept.stale_reason.is_some(), "{kept:?}");
    let sources = "SELECT source_ids_json FROM distilled_units WHERE item_id = $1";
    assert_eq!(store.strings(sources, &broken), ["not json"]);
}

fn pg_store() -> (crate::PgTestGuard, PostgresStore) {
    let guard = crate::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), local_kms()).unwrap();
    (guard, store)
}

#[test]
fn sqlite_an_erasure_takes_the_corrected_copies_of_a_derived_item() {
    check_corrected_copies(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_an_erasure_takes_the_corrected_copies_of_a_derived_item() {
    let (_guard, store) = pg_store();
    check_corrected_copies(&store);
}

/// An erasure reads the corrected copies once, so no correction of its bank may
/// commit between that read and the end of the erasure. The erasure's lock is held
/// here by another connection.
#[test]
fn postgres_a_correction_waits_for_an_erasure_of_its_bank() {
    let (_guard, store) = pg_store();
    let bank = unique("b-correct-waits");
    let item = seed_hub(&store, &bank, &unique("s-item"));
    let spec = correction(&store, &bank, &item);
    let url = crate::db_url::postgres_url_from_env();
    let mut erasure = postgres::Client::connect(url.as_str(), postgres::NoTls).unwrap();
    let mut held = erasure.transaction().unwrap();
    lock_unit_writes(&mut held, &[bank.as_str()].into()).unwrap();

    store.sql("SET lock_timeout = '200ms'");
    let waited = store.correct_item(&spec).expect_err("the bank is locked");
    assert_eq!(waited.code, ErrorCode::StorageBusy, "{waited}");
    held.commit().unwrap();
    store.correct_item(&spec).expect("the bank is free");
}

#[test]
fn sqlite_an_erasure_runs_past_a_unit_record_that_does_not_decode() {
    check_undecodable_record(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn sqlite_a_discard_runs_past_a_unit_record_that_does_not_decode() {
    check_undecodable_discard(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_discard_runs_past_a_unit_record_that_does_not_decode() {
    let (_guard, store) = pg_store();
    check_undecodable_discard(&store);
}

#[test]
fn postgres_an_erasure_runs_past_a_unit_record_that_does_not_decode() {
    let (_guard, store) = pg_store();
    check_undecodable_record(&store);
}
