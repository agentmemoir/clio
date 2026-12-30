// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the withheld decision and the source state on
//! rows the end-to-end scenarios cannot make: a synced unit with no record,
//! units naming each other, and audit rows an earlier release wrote.
//!
//! ## Owns
//! - Snapshot-only decision scenarios
//!
//! ## Does not own
//! - The end-to-end reads on both backends (`clio-mcp`) and the waves
//!   (`clio-write`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{SourceUse, unit_withheld};
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED};
use crate::distilled_unit_store::DistilledUnitStore;
use crate::erase_test_support::{local_kms, memory_item};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::{AmError, ErrorCode, MemoryItem};
use serde_json::{Value, json};

fn record() -> DistilledUnitRecord {
    DistilledUnitRecord::new(
        "bank",
        "unit",
        "hub",
        vec!["n1".into()],
        "hub_distilled",
        "2026-06-01T00:00:00Z",
    )
}

/// A store holding the hub and one source, with no unit yet.
fn store() -> SqliteStore {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    for id in ["hub", "n1"] {
        let item = memory_item("bank", id, "subject");
        store.create_memory_item(&item, "tester").unwrap();
    }
    store
}

fn removed(hub: &str, sources: &[&str]) -> Value {
    json!({"stale_reason": "source_removed", "hub_id": hub, "neighbor_ids": sources})
}

/// Units that only name each other give a rebuild nothing to copy.
#[test]
fn units_naming_each_other_are_decided() {
    let store = store();
    let put = |id: &str, state: Value| {
        let mut item = hub_item("bank", id, "subject", "hub", &[]);
        item.snapshot = Some(state);
        store.create_memory_item(&item, "tester").unwrap();
        item
    };
    let one = put("one", json!({"hub_id": "hub", "neighbor_ids": ["two"]}));
    put("two", json!({"hub_id": "hub", "neighbor_ids": ["one"]}));
    let lost = put("lost", removed("hub", &["mate"]));
    let mate = put("mate", json!({"hub_id": "hub", "neighbor_ids": ["lost"]}));
    let held = put("held", removed("hub", &["n1"]));
    let quoting = put(
        "quoting",
        json!({"hub_id": "hub", "neighbor_ids": ["held"]}),
    );
    let withheld = |item: &MemoryItem| unit_withheld(&store, "bank", item).unwrap();
    let state = |item: &MemoryItem| SourceUse::of(&store, "bank", item).unwrap();

    assert!(!withheld(&one), "nothing was withdrawn");
    assert_eq!(state(&one), SourceUse::Usable);
    assert!(withheld(&lost) && withheld(&mate));
    assert_eq!(state(&mate), SourceUse::Lost);
    assert_eq!(state(&held), SourceUse::Waiting);
    assert!(!withheld(&quoting), "its wave is still to come");
    assert_eq!(state(&quoting), SourceUse::Waiting);

    // A replaced revision is never rebuilt.
    let mut replaced = quoting.clone();
    replaced.tx_until = Some("2026-06-03T00:00:00Z".into());
    assert!(withheld(&replaced));
}

/// A peer holds the item and its snapshot, never the record.
#[test]
fn a_unit_without_a_record_is_decided_from_its_snapshot() {
    let store = store();
    let unit = |state: Value| -> MemoryItem {
        let mut item = hub_item("bank", "unit", "subject", "hub", &["n1"]);
        item.snapshot = Some(state);
        item
    };
    let withheld = |item: &MemoryItem| unit_withheld(&store, "bank", item).unwrap();
    let removed = |hub: &str, sources: &[&str]| json!({"stale_reason": "source_removed", "hub_id": hub, "neighbor_ids": sources});

    assert!(!withheld(&unit(json!({"hub_id": "hub"}))), "current");
    assert!(!withheld(&unit(removed("hub", &["n1"]))), "waiting");
    assert!(withheld(&unit(removed("hub", &[]))), "no source");
    assert!(withheld(&unit(removed("gone", &["n1"]))), "no hub");
    let mut refused = removed("hub", &["n1"]);
    refused["rebuild_refused"] = json!(true);
    assert!(withheld(&unit(refused)), "refused");
    assert!(!withheld(&unit(
        json!({"stale_reason": "revision_rejected"})
    )));
    assert!(!withheld(&unit(json!({
        "stale_reason": "source_removed", "neighbor_ids": ["n1"]
    }))));

    let mut other = unit(removed("gone", &[]));
    other.source_ref = Some("turn".into());
    assert!(!withheld(&other), "only a distilled unit is withheld");
    other.source_ref = Some("hub_distilled".into());
    other.snapshot = None;
    assert!(!withheld(&other), "no snapshot states nothing");
}

/// An earlier release wrote `revision_rejected` over the removal, and its removal
/// rows carried no revision number.
#[test]
fn an_earlier_refusal_is_found_through_the_removal_row() {
    let store = store();
    let item = hub_item("bank", "unit", "subject", "hub", &["n1"]);
    let mut record = record();
    record.source_ids = vec!["n1".into()];
    store
        .commit_distilled_unit(&item, &record, "tester")
        .unwrap();
    store
        // A stamp older than the unit: the caller's, not the time of the write.
        .discard_item("bank", "n1", "withdrawn", "2000-01-01T00:00:00Z", "tester")
        .unwrap();
    let mut refused = store.get_distilled_unit("bank", "unit").unwrap().unwrap();
    refused.stale_reason = Some(STALE_REVISION_REJECTED.into());
    store.update_distilled_unit(&refused, "tester").unwrap();
    let stored = store.get_memory_item("bank", "unit").unwrap().unwrap();
    let sql = |statement: &str| {
        store
            .with_conn(|conn| {
                conn.execute_batch(statement)
                    .map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
            })
            .unwrap();
    };
    let withheld = || unit_withheld(&store, "bank", &stored).unwrap();

    assert!(withheld(), "the removal hit the current revision");
    // As if a later wave had rebuilt the unit before admission refused it.
    sql("UPDATE distilled_units SET revision = 2");
    let mut rebuilt = stored.clone();
    rebuilt.id = "unit:v2".into();
    rebuilt.tx_from = "2999-01-01T00:00:00Z".into();
    let withheld = |item: &MemoryItem| unit_withheld(&store, "bank", item).unwrap();
    assert!(!withheld(&rebuilt), "the removal hit an earlier revision");

    let row = |detail: Value| {
        store
            .record_assoc_audit(
                "bank",
                "hub_distill_source_removed",
                Some("unit"),
                "tester",
                &detail,
            )
            .unwrap();
    };
    row(json!({"removed_id": "n1"}));
    assert!(!withheld(&rebuilt), "it was written later");
    // Closed under a stamp older than the row, as a correction may do.
    let mut closed = rebuilt.clone();
    closed.tx_from = "1999-01-01T00:00:00Z".into();
    closed.tx_until = Some("1999-01-02T00:00:00Z".into());
    assert!(
        withheld(&closed),
        "the current revision when the row was written"
    );
    sql("UPDATE distilled_units SET revision = 3");
    assert!(!withheld(&closed), "replaced before the row was written");
    row(json!({}));
    assert!(withheld(&rebuilt), "a row that names no item");
}
