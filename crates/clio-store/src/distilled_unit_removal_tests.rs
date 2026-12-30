// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the record's removal and refusal transitions
//! and for the withheld decision on rows the end-to-end scenarios cannot make:
//! a synced unit with no record, and audit rows an earlier release wrote.
//!
//! ## Owns
//! - Transition and snapshot-only decision scenarios
//!
//! ## Does not own
//! - The end-to-end reads on both backends (`clio-mcp`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::unit_withheld;
use crate::distilled_revision::snapshot_projection;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};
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
        vec!["n1".into(), "n2".into()],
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

#[test]
fn a_second_removal_keeps_a_recorded_refusal() {
    let mut record = record();
    record.mark_source_removed("t1");
    assert!(!record.rebuild_refused(), "the wave is still to come");

    record.mark_rebuild_refused(None, "t2");
    record.mark_source_removed("t3");

    assert_eq!(record.stale_reason.as_deref(), Some(STALE_SOURCE_REMOVED));
    assert_eq!(
        record.stale_detail.as_deref(),
        Some(STALE_REVISION_REJECTED)
    );
    assert_eq!(snapshot_projection(&record)["rebuild_refused"], true);
}

#[test]
fn a_removal_after_a_plain_refusal_keeps_it() {
    let mut record = record();
    record.mark_rebuild_refused(Some("below_threshold".into()), "t1");
    assert_eq!(
        record.stale_reason.as_deref(),
        Some(STALE_REVISION_REJECTED)
    );
    assert!(
        snapshot_projection(&record)
            .get("rebuild_refused")
            .is_none()
    );

    record.mark_source_removed("t2");

    assert_eq!(record.stale_reason.as_deref(), Some(STALE_SOURCE_REMOVED));
    assert_eq!(record.stale_detail.as_deref(), Some("below_threshold"));
    assert_eq!(snapshot_projection(&record)["rebuild_refused"], true);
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

/// An earlier release wrote `revision_rejected` over the removal, and its first
/// removal rows carried no revision number.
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
        .discard_item("bank", "n1", "withdrawn", "2026-06-02T00:00:00Z", "tester")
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
    assert!(!withheld(), "the removal hit an earlier revision");
    sql(
        "INSERT INTO audit_events (id, bank_id, operation, item_id, actor, detail_json, created_at)
         VALUES ('old', 'bank', 'hub_distill_source_removed', 'unit', 'tester', '{}', '2026')",
    );
    assert!(withheld(), "an unnumbered removal");
}
