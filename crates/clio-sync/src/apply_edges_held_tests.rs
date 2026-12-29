// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a node applies each triple close
//! once, although no edge there shows that it holds the close.
//!
//! ## Owns
//! - A close, or another copy of it, that arrives after a copy that found no edge
//! - A copy of the node's own close after the edge it ended was erased
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - A held close that an edge or the journal shows (`apply_edges_echo_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a node forgets a close it took or sent; they never change the
//! close.
//!
//! Keep this module focused on closes that no edge shows.

use super::apply_edges_copy_tests::erase_the_first_subject;
use super::apply_edges_echo_tests::{AGAIN, LATER, fact, open_edges, pull_from};
use crate::client::client_tests::serve;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres_pair, on_sqlite, serve_keyed,
};
use crate::protocol::RefusedRow;
use clio_store::SyncJournalRow;
use clio_types::{CloseOrigin, PeerClose};

/// `peer` takes the close from `from` on its own edge `id` and pushes its copy to `node`.
fn send_a_copy<A: Records, B: Records>(peer: &Device<A>, id: &str, from: &str, node: &Device<B>) {
    peer.record_triple(id, "s1", OLD, AGAIN);
    pull_from(peer, from);
    assert!(open_edges(peer).is_empty(), "the peer takes the close");
    let server = serve_keyed(&node.store);
    let pushed = peer.push(server.addr());
    // The peer also sends the items it pulled, and the node refuses those of an erased
    // subject.
    let refused = |row: &RefusedRow| row.entity_kind == "triple";
    assert!(!pushed.refused_rows.iter().any(refused), "the copy arrives");
    server.stop();
}

/// The node gets a copy of the close while it has no edge of the fact, then states the
/// fact.
fn restated_after_a_copy<S: Records>(node: &Device<S>, peer: &Device<S>, relay: &str) {
    on_sqlite(|first| {
        first.write_triple("first", "s1", OLD, Some(RECENT));
        first.push(relay);
    });
    send_a_copy(peer, "theirs", relay, node);
    node.record_triple("again", "s1", OLD, AGAIN);
}

fn the_close_after_its_copy<S: Records>(node: &Device<S>, peer: &Device<S>) {
    let (relay, _store, _kms) = serve(&[BANK]);
    restated_after_a_copy(node, peer, relay.addr());
    pull_from(node, relay.addr());
    assert_eq!(open_edges(node), ["again"]);
    let rows = node.store.journal_list_since(BANK, 0, 10).expect("journal");
    assert!(
        rows.iter().any(|row| row.entity_id == "first"),
        "the close itself arrived"
    );
    relay.stop();
}

fn another_copy_after_the_first<S: Records>(node: &Device<S>, peer: &Device<S>) {
    let (relay, _store, _kms) = serve(&[BANK]);
    restated_after_a_copy(node, peer, relay.addr());
    on_sqlite(|third| send_a_copy(third, "third", relay.addr(), node));
    assert_eq!(open_edges(node), ["again"]);
    relay.stop();
}

fn a_copy_of_its_own_erased_close<S: Records>(node: &Device<S>, peer: &Device<S>) {
    let (relay, _store, _kms) = serve(&[BANK]);
    node.record_triple_of("subject-a", "first", "s1", OLD, OLD);
    node.writer
        .triple_end(BANK, "s1", "uses", None, RECENT, RECENT)
        .expect("close");
    node.push(relay.addr());
    erase_the_first_subject(node);
    let edge = node.writer.get_triple(BANK, "first").expect("read");
    assert!(edge.is_none(), "the erasure removes the edge");
    node.record_triple_of("subject-b", "again", "s1", OLD, AGAIN);
    send_a_copy(peer, "theirs", relay.addr(), node);
    assert_eq!(open_edges(node), ["again"]);
    relay.stop();
}

/// Release 0.4.4 journaled a close it took and recorded it nowhere else.
fn a_copy_of_a_close_from_before_the_record<S: Records>(node: &Device<S>, _: &Device<S>) {
    let first = CloseOrigin {
        mutation: "first-close".into(),
        edge: "first".into(),
        at: RECENT.into(),
        stated: None,
    };
    node.store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: first.mutation.clone(),
            bank_id: BANK.into(),
            entity_kind: "triple".into(),
            entity_id: first.edge.clone(),
            op: "invalidate".into(),
            transaction_time: RECENT.into(),
            device_id: "first-node".into(),
            content_hash: "hash".into(),
            content_sealed: None,
            client_encrypted: false,
            admission_receipt: None,
            created_at: RECENT.into(),
            copy_owner: None,
        })
        .expect("journal");
    node.record_triple("again", "s1", OLD, AGAIN);
    let copy = PeerClose {
        fact: &fact(),
        mutation: "copy",
        edge: "theirs",
        at: LATER,
        stated: None,
        copy_of: Some(&first),
    };
    node.store.triple_end_peer(&copy).expect("copy");
    assert_eq!(open_edges(node), ["again"]);
}

#[test]
fn sqlite_a_close_after_its_copy_met_no_edge_leaves_a_later_statement_open() {
    on_sqlite(|a| on_sqlite(|b| the_close_after_its_copy(a, b)));
}

#[test]
fn postgres_a_close_after_its_copy_met_no_edge_leaves_a_later_statement_open() {
    on_postgres_pair(the_close_after_its_copy);
}

#[test]
fn sqlite_another_copy_of_a_close_met_with_no_edge_leaves_a_later_statement_open() {
    on_sqlite(|a| on_sqlite(|b| another_copy_after_the_first(a, b)));
}

#[test]
fn postgres_another_copy_of_a_close_met_with_no_edge_leaves_a_later_statement_open() {
    on_postgres_pair(another_copy_after_the_first);
}

#[test]
fn sqlite_a_copy_of_its_own_erased_close_leaves_a_later_statement_open() {
    on_sqlite(|a| on_sqlite(|b| a_copy_of_its_own_erased_close(a, b)));
}

#[test]
fn postgres_a_copy_of_its_own_erased_close_leaves_a_later_statement_open() {
    on_postgres_pair(a_copy_of_its_own_erased_close);
}

#[test]
fn sqlite_a_copy_of_a_close_journaled_by_an_earlier_release_leaves_a_later_statement_open() {
    on_sqlite(|a| on_sqlite(|b| a_copy_of_a_close_from_before_the_record(a, b)));
}

#[test]
fn postgres_a_copy_of_a_close_journaled_by_an_earlier_release_leaves_a_later_statement_open() {
    on_postgres_pair(a_copy_of_a_close_from_before_the_record);
}
