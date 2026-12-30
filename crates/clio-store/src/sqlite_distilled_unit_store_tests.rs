// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the SQLite distilled-unit contract
//! surface and the transaction of the writes that project a snapshot again.
//!
//! ## Owns
//! - The write lock of the update, the compare-and-set, and the discard cascade
//! - One wave through every call of the trait
//! - The read of the items a unit quotes, shared with the PostgreSQL tests
//!
//! ## Does not own
//! - Compare-and-set outcomes (`distilled_unit_cas_tests`)
//! - Intent outcomes (`distill_intent_tests`)
//!
//! ## Boundary
//!
//! Changes to the SQLite contract surface should normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::distill_intent::DistillIntent;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit_store::DistilledUnitStore;
use crate::erase_test_support::{local_kms, memory_item, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::scratch_dir;
use clio_types::ErrorCode;
use std::time::Duration;

const LATER: &str = "2026-07-01T00:00:00Z";

#[test]
fn a_write_that_projects_a_snapshot_takes_the_write_lock_before_it_reads() {
    let dir = scratch_dir("clio-projection-lock");
    let path = dir.join("store.db");
    let store = SqliteStore::open(&path, local_kms()).unwrap();
    let (bank, subject, hub) = (unique("b-lock"), unique("s-lock"), unique("hub"));
    let id = format!("hub-distill:{bank}:{hub}");
    let unit = record(&bank, &id, &hub, &[]);
    let item = hub_item(&bank, &id, &subject, &hub, &[]);
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    store
        .with_conn(|conn| conn.busy_timeout(Duration::ZERO).am("test timeout"))
        .unwrap();

    // Another writer holds the lock, so each write is refused. It must be
    // refused as its transaction begins, before it has read a row.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refused = [
        store.update_distilled_unit(&unit, "agent").unwrap_err(),
        store
            .update_distilled_unit_if_unchanged(&unit, &unit, "agent")
            .unwrap_err(),
        store
            .discard_item(&bank, &id, "cleanup", LATER, "agent")
            .unwrap_err(),
    ];
    let steps = refused.map(|err| err.message.split(':').next().unwrap().to_owned());
    assert_eq!(
        steps,
        [
            "distilled unit update begin",
            "distilled unit compare-and-set begin",
            "discard begin",
        ]
    );
    drop((other, store));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_trait_carries_a_wave_from_its_claim_to_its_completion() {
    let store = SqliteStore::open_in_memory(local_kms()).unwrap();
    let (bank, subject, hub) = (unique("b-wave"), unique("s-wave"), unique("hub"));
    let id = format!("hub-distill:{bank}:{hub}");
    let intent = DistillIntent::new(&bank, &hub, id.clone(), "agent", "1780272000000");
    assert!(store.write_distill_intent(&bank, &intent).unwrap());
    let unit = record(&bank, &id, &hub, &[]);
    let item = hub_item(&bank, &id, &subject, &hub, &[]);
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    let listed = store.list_distilled_units(&bank).unwrap();
    assert_eq!(listed, std::slice::from_ref(&unit));
    let claimed = store.distilled_unit_claim_state(&bank, std::slice::from_ref(&id));
    assert_eq!(claimed.unwrap().len(), 1);

    let mut next = unit;
    next.revision = 2;
    next.distilled_at = LATER.into();
    let revised = hub_item(&bank, &next.current_revision_item_id(), &subject, &hub, &[]);
    store
        .revise_distilled_unit(&next, &revised, "agent")
        .unwrap();
    let completed = store.complete_distill_intent(&bank, &hub, &revised.id);
    assert!(completed.unwrap());
    let stored = store.get_distill_intent(&bank, &hub).unwrap().unwrap();
    assert!(stored.is_complete());

    let mut stale = next.clone();
    assert!(stale.mark_source_changed("2026-07-02T00:00:00Z"));
    let write = || store.update_distilled_unit_if_unchanged(&next, &stale, "agent");
    assert!(write().unwrap());
    assert!(!write().unwrap(), "the row has moved since it was read");
    store.update_distilled_unit(&stale, "agent").unwrap();
    let mut elsewhere = stale.clone();
    elsewhere.item_id.push_str(":other");
    let err = store
        .update_distilled_unit_if_unchanged(&stale, &elsewhere, "agent")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
}

/// The read says yes only when no quoted item is discarded or is itself a unit.
pub(crate) fn check_quoted_items_read(store: &impl Store) {
    let (bank, subject) = (unique("b-quoted"), unique("s-quoted"));
    let (plain, gone, id) = (unique("plain"), unique("gone"), unique("unit"));
    for item in [&plain, &gone] {
        let item = memory_item(&bank, item, &subject);
        store.create_memory_item(&item, "agent").unwrap();
    }
    store
        .discard_item(&bank, &gone, "cleanup", LATER, "agent")
        .unwrap();
    let unit = record(&bank, &id, &plain, &[]);
    let item = hub_item(&bank, &id, &subject, &plain, &[]);
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    let read = |ids: &[&String]| {
        let ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
        store.quotes_no_unit_or_discarded(&bank, &ids).unwrap()
    };
    assert!(read(&[&plain]));
    assert!(!read(&[&plain, &gone]));
    assert!(!read(&[&id]));
}

#[test]
fn sqlite_reads_whether_a_unit_or_a_discarded_item_is_quoted() {
    check_quoted_items_read(&SqliteStore::open_in_memory(local_kms()).unwrap());
}
