// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a peer gets what a distilled unit's
//! record writes into its item, after a push and a pull, and that the peer's own
//! later edit of that item stays.
//!
//! ## Owns
//! - A stale marker and a removed source reaching the peer, on both backends
//! - The rewrite a discard received by sync makes on the node that holds the record
//!
//! ## Does not own
//! - The stamp and queue row of the write itself (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when a peer is left with old unit content; they never change
//! the push.

use crate::apply_fixtures::item;
use crate::client::client_tests::{paired_cfg, serve, sqlite};
use crate::client::{SyncClientConfig, pull, push};
use crate::client_feed_queue_fixtures::{BANK, Records};
use clio_store::{
    DistilledUnitRecord, DistilledUnitStore, LocalDevKms, PostgresStore, STALE_SOURCE_CHANGED,
    ScopedSchema, SqliteStore, snapshot_projection,
};
use clio_types::MemoryItem;
use serde_json::{Value, json};
use std::sync::Arc;

/// The unit's first write, with milliseconds as a store writes them.
const FIRST: &str = "1772323200500";
/// A later write, so the first push moves its position past the unit.
const LATER: &str = "1772409600000";
/// The discard, and the peer's own edit, after every write above.
const AFTER: &str = "1772496000000";
const UNIT: &str = "hub-distill:unit";

/// One node of a pair: its own store and key provider, the shared sync key.
fn node<S: Records>(device: &str, store: &Arc<S>, addr: &str) -> SyncClientConfig {
    SyncClientConfig {
        store: store.clone(),
        sync: store.clone(),
        ..paired_cfg(device, &sqlite(), addr)
    }
}

fn send<S: Records>(device: &str, store: &Arc<S>, addr: &str) {
    let status = push(&node(device, store, addr), &[BANK.to_owned()]).expect("push");
    assert_eq!(status[0].pending_push, 0, "{device} sends everything");
}

fn receive<S: Records>(device: &str, store: &Arc<S>, addr: &str) {
    pull(&node(device, store, addr), &[BANK.to_owned()]).expect("pull");
}

/// The unit, distilled from a hub and two sources, written on `store`.
fn seed<S: Records + DistilledUnitStore>(store: &S) -> DistilledUnitRecord {
    for (id, stamp) in [("hub", FIRST), ("s1", FIRST), ("s2", LATER)] {
        let source = item(BANK, id, id, stamp, id);
        store.create_memory_item(&source, "agent").expect("source");
    }
    let sources = ["s1".to_owned(), "s2".to_owned()];
    let record = DistilledUnitRecord::new(BANK, UNIT, "hub", sources, "hub_distilled", FIRST);
    let mut unit = item(BANK, UNIT, "unit", FIRST, "the unit");
    unit.source_ref = Some("hub_distilled".to_owned());
    unit.snapshot = Some(snapshot_projection(&record));
    store
        .commit_distilled_unit(&unit, &record, "agent")
        .expect("unit");
    record
}

fn mark_stale<S: DistilledUnitStore>(store: &S, record: &DistilledUnitRecord) {
    let mut stale = record.clone();
    stale.stale_reason = Some(STALE_SOURCE_CHANGED.to_owned());
    stale.stale_at = Some("2026-03-02T00:00:00Z".to_owned());
    assert!(
        store
            .update_distilled_unit_if_unchanged(record, &stale, "agent")
            .expect("mark stale")
    );
}

fn unit<S: Records>(store: &S) -> MemoryItem {
    store
        .get_memory_item(BANK, UNIT)
        .expect("read")
        .expect("unit")
}

fn snapshot<S: Records>(store: &S) -> Value {
    unit(store).snapshot.expect("snapshot")
}

fn a_marker_and_a_removed_source_reach_the_peer<S: Records + DistilledUnitStore>(
    one: &Arc<S>,
    two: &Arc<S>,
) {
    let (server, _relay, _kms) = serve(&[BANK]);
    let record = seed(one.as_ref());
    send("dev-a", one, server.addr());
    receive("dev-b", two, server.addr());
    assert_eq!(snapshot(two.as_ref()), snapshot_projection(&record));

    mark_stale(one.as_ref(), &record);
    send("dev-a", one, server.addr());
    receive("dev-b", two, server.addr());
    assert_eq!(snapshot(two.as_ref())["stale_reason"], STALE_SOURCE_CHANGED);

    one.discard_item(BANK, "s1", "outdated", AFTER, "agent")
        .expect("discard");
    send("dev-a", one, server.addr());
    receive("dev-b", two, server.addr());
    let held = snapshot(two.as_ref());
    assert_eq!(held["neighbor_ids"], json!(["s2"]));
    assert_eq!(held, snapshot(one.as_ref()));
}

fn a_later_edit_on_the_peer_stays<S: Records + DistilledUnitStore>(one: &Arc<S>, two: &Arc<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    let record = seed(one.as_ref());
    send("dev-a", one, server.addr());
    receive("dev-b", two, server.addr());

    let mut edit = unit(two.as_ref());
    edit.gist = Some("edited on the peer".to_owned());
    edit.updated_at = AFTER.to_owned();
    two.update_memory_item(&edit, "agent").expect("edit");
    mark_stale(one.as_ref(), &record);
    send("dev-a", one, server.addr());
    receive("dev-b", two, server.addr());
    assert_eq!(unit(two.as_ref()).gist, edit.gist);
    assert_eq!(snapshot(two.as_ref()), snapshot_projection(&record));

    send("dev-b", two, server.addr());
    receive("dev-a", one, server.addr());
    assert_eq!(unit(one.as_ref()).gist, edit.gist);
}

/// The holder of the record rewrites its unit while it applies the peer's discard, and
/// the peer, which has no record, gets that rewrite from the holder.
fn a_discard_received_by_sync_sends_the_holders_rewrite<S: Records + DistilledUnitStore>(
    holder: &Arc<S>,
    peer: &Arc<S>,
) {
    let (server, _relay, _kms) = serve(&[BANK]);
    seed(holder.as_ref());
    send("dev-a", holder, server.addr());
    receive("dev-b", peer, server.addr());

    peer.discard_item(BANK, "s1", "outdated", AFTER, "agent")
        .expect("discard");
    send("dev-b", peer, server.addr());
    receive("dev-a", holder, server.addr());
    assert_eq!(snapshot(holder.as_ref())["neighbor_ids"], json!(["s2"]));

    send("dev-a", holder, server.addr());
    receive("dev-b", peer, server.addr());
    assert_eq!(snapshot(peer.as_ref()), snapshot(holder.as_ref()));
}

fn on_sqlite(scenario: impl FnOnce(&Arc<SqliteStore>, &Arc<SqliteStore>)) {
    scenario(&sqlite(), &sqlite());
}

fn on_postgres(scenario: impl FnOnce(&Arc<PostgresStore>, &Arc<PostgresStore>)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let (one, two) = (ScopedSchema::new(&url), ScopedSchema::new(&url));
    let open = |schema: &ScopedSchema| {
        let store = PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new()));
        Arc::new(store.expect("postgres"))
    };
    scenario(&open(&one), &open(&two));
}

#[test]
fn sqlite_a_marker_and_a_removed_source_reach_the_peer() {
    on_sqlite(a_marker_and_a_removed_source_reach_the_peer);
}

#[test]
fn postgres_a_marker_and_a_removed_source_reach_the_peer() {
    on_postgres(a_marker_and_a_removed_source_reach_the_peer);
}

#[test]
fn sqlite_a_later_edit_on_the_peer_stays() {
    on_sqlite(a_later_edit_on_the_peer_stays);
}

#[test]
fn postgres_a_later_edit_on_the_peer_stays() {
    on_postgres(a_later_edit_on_the_peer_stays);
}

#[test]
fn sqlite_a_discard_received_by_sync_sends_the_holders_rewrite() {
    on_sqlite(a_discard_received_by_sync_sends_the_holders_rewrite);
}

#[test]
fn postgres_a_discard_received_by_sync_sends_the_holders_rewrite() {
    on_postgres(a_discard_received_by_sync_sends_the_holders_rewrite);
}
