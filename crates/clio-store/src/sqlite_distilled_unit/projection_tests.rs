// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the change stamp and the send queue row of a
//! unit's snapshot write: one that moves the snapshot is sent again, one that does
//! not is no change.
//!
//! ## Owns
//! - The SQLite scenarios (Postgres delivery is proved through sync in `clio-sync`)
//!
//! ## Does not own
//! - What a push sends and what a peer does with it (`clio-sync`)
//!
//! ## Boundary
//!
//! Tests here break when a unit's rewrite can stay on this node; they never change
//! the write.

use crate::distilled_revision::snapshot_projection;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::{DistilledUnitRecord, STALE_SOURCE_CHANGED};
use crate::distilled_unit_store::DistilledUnitStore;
use crate::erase_test_support::{local_kms, memory_item, unique};
use crate::send_queue::{PushSettlement, SendQueueStore};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store::SyncStore;
use clio_types::MemoryItem;

/// The unit's first write, with milliseconds as a store writes them.
const FIRST: &str = "1772323200500";
/// The first whole second after [`FIRST`].
const NEXT: &str = "1772323201000";
/// A push position later than every row below.
const POSITION: &str = "2026-04-01T00:00:00Z";

fn sqlite() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).unwrap()
}

fn written_first(bank: &str, id: &str) -> MemoryItem {
    let mut item = memory_item(bank, id, id);
    for time in [
        &mut item.valid_from,
        &mut item.tx_from,
        &mut item.created_at,
        &mut item.updated_at,
    ] {
        FIRST.clone_into(time);
    }
    item
}

/// A unit and its two sources written at [`FIRST`], with the push position past them.
fn seed(store: &SqliteStore, bank: &str) -> DistilledUnitRecord {
    let sources = [format!("{bank}-s1"), format!("{bank}-s2")];
    for id in &sources {
        store
            .create_memory_item(&written_first(bank, id), "agent")
            .unwrap();
    }
    let (unit_id, hub) = (format!("{bank}-unit"), format!("{bank}-hub"));
    let record = record(bank, &unit_id, &hub, &sources);
    let mut unit = written_first(bank, &unit_id);
    unit.source_ref = Some(record.marker.clone());
    unit.snapshot = Some(snapshot_projection(&record));
    store
        .commit_distilled_unit(&unit, &record, "agent")
        .unwrap();
    let start = "1970-01-01T00:00:00Z\u{1f}";
    // Sent means with the mark the feed read with the row.
    let sent = store.feed_items(bank, start, 10).unwrap().into_iter();
    let passed = PushSettlement {
        kind: "item",
        advance: Some((start.to_owned(), format!("{POSITION}\u{1f}z"))),
        page: sent.map(|row| (row.entity_id, row.change_mark)).collect(),
        ..PushSettlement::default()
    };
    store.push_settle(bank, &passed).unwrap();
    record
}

fn unit_item(store: &SqliteStore, record: &DistilledUnitRecord) -> MemoryItem {
    store
        .get_memory_item(&record.bank_id, &record.item_id)
        .unwrap()
        .unwrap()
}

fn queued(store: &SqliteStore, bank: &str) -> Vec<String> {
    let page = store.send_queue_page(bank, 10).unwrap();
    page.into_iter().map(|row| row.record_id).collect()
}

#[test]
fn a_moved_projection_takes_the_next_second_and_is_queued() {
    let store = &sqlite();
    let bank = unique("projection-moved");
    let record = seed(store, &bank);
    assert_eq!(queued(store, &bank), [] as [String; 0]);
    let mut stale = record.clone();
    stale.stale_reason = Some(STALE_SOURCE_CHANGED.to_owned());
    stale.stale_at = Some("2026-03-02T00:00:00Z".to_owned());

    store.update_distilled_unit(&stale, "agent").unwrap();

    let unit = unit_item(store, &record);
    assert_eq!(unit.updated_at, NEXT);
    assert_eq!(unit.snapshot, Some(snapshot_projection(&stale)));
    assert_eq!(queued(store, &bank), [record.item_id]);
}

#[test]
fn an_unmoved_projection_leaves_the_item_alone() {
    let store = &sqlite();
    let bank = unique("projection-same");
    let record = seed(store, &bank);
    let before = unit_item(store, &record);

    store.update_distilled_unit(&record, "agent").unwrap();

    assert_eq!(unit_item(store, &record), before);
    assert_eq!(queued(store, &bank), [] as [String; 0]);
}

/// A discard that arrives by sync queues nothing for the discarded source, which the
/// peer holds, and does queue the unit's item, which only this node rewrites.
#[test]
fn a_rewrite_under_the_sync_actor_is_queued() {
    let store = &sqlite();
    let bank = unique("projection-sync");
    let record = seed(store, &bank);

    store
        .discard_item(
            &bank,
            &format!("{bank}-s1"),
            "sync discard",
            "2026-03-02T00:00:00Z",
            "sync-apply",
        )
        .unwrap();

    assert_eq!(unit_item(store, &record).updated_at, NEXT);
    assert_eq!(queued(store, &bank), [record.item_id]);
}
