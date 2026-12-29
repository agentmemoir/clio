// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a fact one node adds again, with the
//! same object, stays open on a peer that holds its own edge of it.
//!
//! ## Owns
//! - An add of the same fact with and without supersede, then a push by the writer
//!   and a pull by the peer
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - A close that comes back to a node that holds it (`apply_edges_echo_tests`)
//!
//! ## Boundary
//!
//! Tests here break when adding a fact again ends it on a peer; they never change the
//! write.
//!
//! Keep this module focused on a fact added again by one of two nodes.

use super::apply_edges_echo_tests::{AGAIN, open_edges, pull_from};
use crate::client::client_tests::serve;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, edge_of, on_postgres_pair, on_sqlite,
};
use clio_types::ErrorCode;

/// Each node adds the fact with an edge of its own, and both push and pull.
fn both_hold_the_fact<S: Records>(writer: &Device<S>, peer: &Device<S>, addr: &str) {
    writer.record_triple("first", "s1", OLD, OLD);
    peer.record_triple("theirs", "s1", OLD, RECENT);
    writer.push(addr);
    peer.push(addr);
    pull_from(writer, addr);
    pull_from(peer, addr);
    assert_eq!(open_edges(writer), ["first"]);
    assert_eq!(open_edges(peer), ["theirs"]);
}

fn added_again_with_supersede<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    both_hold_the_fact(writer, peer, server.addr());
    writer.record_triple("again", "s1", OLD, AGAIN);
    writer.push(server.addr());
    pull_from(peer, server.addr());
    assert_eq!(open_edges(writer), ["again"], "the writer holds the fact");
    assert_eq!(open_edges(peer), ["theirs"], "the peer keeps the fact");
    server.stop();
}

fn added_again_without_supersede<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    both_hold_the_fact(writer, peer, server.addr());
    let (item, edge) = edge_of("again", "s1", OLD, AGAIN, AGAIN);
    let refused = writer
        .writer
        .commit_triple_add(&item, &edge, false, "agent")
        .expect_err("an open edge of the fact refuses the add");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert!(refused.message.contains("open subject+predicate edge"));
    writer.push(server.addr());
    pull_from(peer, server.addr());
    assert_eq!(open_edges(writer), ["first"], "the writer holds the fact");
    assert_eq!(open_edges(peer), ["theirs"], "the peer keeps the fact");
    server.stop();
}

#[test]
fn sqlite_a_fact_added_again_stays_open_on_a_peer() {
    on_sqlite(|writer| on_sqlite(|peer| added_again_with_supersede(writer, peer)));
}

#[test]
fn postgres_a_fact_added_again_stays_open_on_a_peer() {
    on_postgres_pair(added_again_with_supersede);
}

#[test]
fn sqlite_a_refused_add_leaves_the_fact_open_on_a_peer() {
    on_sqlite(|writer| on_sqlite(|peer| added_again_without_supersede(writer, peer)));
}

#[test]
fn postgres_a_refused_add_leaves_the_fact_open_on_a_peer() {
    on_postgres_pair(added_again_without_supersede);
}
