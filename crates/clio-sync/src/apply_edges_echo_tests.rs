// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a triple close a node already holds
//! changes nothing when a pull brings it back.
//!
//! ## Owns
//! - A fact ended, then stated again, through pushes and pulls: the node's own
//!   close coming back, a peer's copy of it, and a new close from a peer
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - Which rows show that a close is held (`clio_types::PeerClose`)
//!
//! ## Boundary
//!
//! Tests here break when a held close ends an edge or a new one does not; they
//! never change the close.
//!
//! Keep this module focused on closes of a fact stated again.

use crate::client::client_tests::serve;
use crate::client::pull;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres, on_postgres_pair, on_sqlite, serve_keyed,
};
use clio_types::{PeerClose, TimeAxis, TripleQuery};

/// The time the fact is stated again, after its close.
pub(super) const AGAIN: &str = "2026-04-01T00:00:00Z";
/// A time after `AGAIN`.
pub(super) const LATER: &str = "2026-05-01T00:00:00Z";

pub(super) fn fact() -> TripleQuery {
    TripleQuery {
        bank_id: BANK.into(),
        subject: Some("s1".into()),
        predicate: Some("uses".into()),
        object: None,
        as_of: None,
        time_axis: TimeAxis::default(),
    }
}

pub(super) fn open_edges<S: Records>(device: &Device<S>) -> Vec<String> {
    let edges = device.store.query_triples(&fact()).expect("query");
    edges.into_iter().map(|edge| edge.id).collect()
}

pub(super) fn pull_from<S: Records>(device: &Device<S>, addr: &str) {
    pull(&device.config(addr), &[BANK.to_owned()]).expect("pull");
}

/// A peer's close that names an edge this device does not have.
fn take_copy<S: Records>(device: &Device<S>, at: &str) {
    let fact = fact();
    let close = PeerClose {
        fact: &fact,
        mutation: "peer-close",
        edge: "peer",
        at,
        stated: None,
        copy_of: None,
    };
    device.store.triple_end_peer(&close).expect("close");
}

fn its_own_close<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.write_triple("first", "s1", OLD, Some(RECENT));
    device.record_triple("again", "s1", OLD, AGAIN);
    device.push(server.addr());
    pull_from(device, server.addr());
    assert_eq!(
        open_edges(device),
        ["again"],
        "after its own close came back"
    );
    // A peer that ended its own edge when it took that close sends the same time.
    take_copy(device, RECENT);
    assert_eq!(open_edges(device), ["again"], "after a peer's copy");
    server.stop();
}

fn its_own_stated_end_alone<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.state_triple("first", "s1", OLD, RECENT, AGAIN);
    device.push(server.addr());
    pull_from(device, server.addr());
    // The stated end is past, so the edge shows on the record time axis only.
    let recorded = TripleQuery {
        time_axis: TimeAxis::Transaction,
        ..fact()
    };
    let edges = device.store.query_triples(&recorded).expect("query");
    assert_eq!(edges.len(), 1);
    server.stop();
}

/// The close goes out at the stated end, which the edge loses when it is replaced.
fn its_own_stated_end<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.state_triple("first", "s1", OLD, RECENT, AGAIN);
    device.push(server.addr());
    device.record_triple("again", "s1", OLD, LATER);
    pull_from(device, server.addr());
    assert_eq!(open_edges(device), ["again"]);
    server.stop();
}

/// The peer records the fact after the close, so its own end of it is moved.
fn a_peers_moved_copy<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.write_triple("first", "s1", OLD, Some(RECENT));
    device.record_triple("again", "s1", OLD, AGAIN);
    device.push(server.addr());
    on_sqlite(|peer| {
        peer.record_triple("theirs", "s1", OLD, AGAIN);
        pull_from(peer, server.addr());
        assert!(open_edges(peer).is_empty(), "the peer takes the close");
        peer.push(server.addr());
    });
    pull_from(device, server.addr());
    assert_eq!(open_edges(device), ["again"]);
    server.stop();
}

/// The edge was recorded after its close, so only its valid end names the time.
fn a_copy_of_a_close_moved_here<S: Records>(device: &Device<S>) {
    device.record_triple("first", "s1", OLD, AGAIN);
    device
        .writer
        .triple_end(BANK, "s1", "uses", None, RECENT, RECENT)
        .expect("close");
    device.record_triple("again", "s1", OLD, LATER);
    take_copy(device, RECENT);
    assert_eq!(open_edges(device), ["again"]);
}

fn a_new_close_from_a_peer<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.write_triple("first", "s1", OLD, Some(RECENT));
    device.record_triple("again", "s1", OLD, AGAIN);
    on_sqlite(|peer| {
        peer.write_triple("theirs", "s1", OLD, Some(LATER));
        peer.push(server.addr());
    });
    pull_from(device, server.addr());
    assert!(open_edges(device).is_empty(), "a later close ends the edge");
    server.stop();
}

/// The peer's copy reaches the node after it replaced the stated end the close was
/// sent at.
fn a_copy_after_a_replaced_stated_end<S: Records>(device: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.state_triple("first", "s1", OLD, RECENT, AGAIN);
    device.push(server.addr());
    device.record_triple("again", "s1", OLD, LATER);
    peer.record_triple("theirs", "s1", OLD, AGAIN);
    pull_from(peer, server.addr());
    assert!(open_edges(peer).is_empty(), "the peer takes the close");
    let node = serve_keyed(&device.store);
    let pushed = peer.push(node.addr());
    assert!(pushed.refused_rows.is_empty(), "the node takes the copy");
    assert_eq!(open_edges(device), ["again"]);
    node.stop();
    server.stop();
}

/// The node took the close while it had no edge of the fact, so no edge of it shows
/// that the close is held.
fn a_copy_of_a_close_taken_with_no_edge<S: Records>(device: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    on_sqlite(|first| {
        first.write_triple("first", "s1", OLD, Some(RECENT));
        first.push(server.addr());
    });
    pull_from(device, server.addr());
    device.record_triple("again", "s1", OLD, AGAIN);
    peer.record_triple("theirs", "s1", OLD, AGAIN);
    pull_from(peer, server.addr());
    assert!(open_edges(peer).is_empty(), "the peer takes the close");
    let pushed = peer.push(server.addr());
    assert!(pushed.refused_rows.is_empty(), "the server takes the copy");
    pull_from(device, server.addr());
    assert_eq!(open_edges(device), ["again"]);
    server.stop();
}

/// The copy arrives before the close it is a copy of, and at a later time.
fn a_copy_before_its_close<S: Records>(device: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    on_sqlite(|first| {
        first.write_triple("first", "s1", OLD, Some(RECENT));
        first.push(server.addr());
    });
    peer.record_triple("theirs", "s1", OLD, AGAIN);
    pull_from(peer, server.addr());
    device.record_triple("mine", "s1", OLD, AGAIN);
    let node = serve_keyed(&device.store);
    peer.push(node.addr());
    node.stop();
    assert!(open_edges(device).is_empty(), "the copy ends the edge");
    device.record_triple("again", "s1", OLD, LATER);
    pull_from(device, server.addr());
    assert_eq!(open_edges(device), ["again"]);
    let close = device.store.journal_list_since(BANK, 0, 10).expect("rows");
    let taken = close.iter().filter(|row| row.entity_id == "first").count();
    assert_eq!(taken, 1, "the close itself arrived");
    server.stop();
}

#[test]
fn sqlite_a_close_after_its_copy_leaves_a_restated_fact_open() {
    on_sqlite(|device| on_sqlite(|peer| a_copy_before_its_close(device, peer)));
}

#[test]
fn postgres_a_close_after_its_copy_leaves_a_restated_fact_open() {
    on_postgres_pair(a_copy_before_its_close);
}

#[test]
fn sqlite_a_copy_after_a_replaced_stated_end_leaves_a_restated_fact_open() {
    on_sqlite(|device| on_sqlite(|peer| a_copy_after_a_replaced_stated_end(device, peer)));
}

#[test]
fn postgres_a_copy_after_a_replaced_stated_end_leaves_a_restated_fact_open() {
    on_postgres_pair(a_copy_after_a_replaced_stated_end);
}

#[test]
fn sqlite_a_copy_of_a_close_taken_with_no_edge_leaves_a_later_statement_open() {
    on_sqlite(|device| on_sqlite(|peer| a_copy_of_a_close_taken_with_no_edge(device, peer)));
}

#[test]
fn postgres_a_copy_of_a_close_taken_with_no_edge_leaves_a_later_statement_open() {
    on_postgres_pair(a_copy_of_a_close_taken_with_no_edge);
}

#[test]
fn sqlite_its_own_close_leaves_a_restated_fact_open() {
    on_sqlite(its_own_close);
}

#[test]
fn postgres_its_own_close_leaves_a_restated_fact_open() {
    on_postgres(its_own_close);
}

#[test]
fn sqlite_its_own_stated_end_leaves_a_restated_fact_open() {
    on_sqlite(its_own_stated_end);
}

#[test]
fn postgres_its_own_stated_end_leaves_a_restated_fact_open() {
    on_postgres(its_own_stated_end);
}

#[test]
fn sqlite_its_own_stated_end_leaves_the_edge_recorded() {
    on_sqlite(its_own_stated_end_alone);
}

#[test]
fn postgres_its_own_stated_end_leaves_the_edge_recorded() {
    on_postgres(its_own_stated_end_alone);
}

#[test]
fn sqlite_a_peers_moved_copy_leaves_a_restated_fact_open() {
    on_sqlite(a_peers_moved_copy);
}

#[test]
fn postgres_a_peers_moved_copy_leaves_a_restated_fact_open() {
    on_postgres(a_peers_moved_copy);
}

#[test]
fn sqlite_a_copy_of_a_close_moved_here_leaves_a_restated_fact_open() {
    on_sqlite(a_copy_of_a_close_moved_here);
}

#[test]
fn postgres_a_copy_of_a_close_moved_here_leaves_a_restated_fact_open() {
    on_postgres(a_copy_of_a_close_moved_here);
}

#[test]
fn sqlite_a_new_close_from_a_peer_ends_the_open_edge() {
    on_sqlite(a_new_close_from_a_peer);
}

#[test]
fn postgres_a_new_close_from_a_peer_ends_the_open_edge() {
    on_postgres(a_new_close_from_a_peer);
}
