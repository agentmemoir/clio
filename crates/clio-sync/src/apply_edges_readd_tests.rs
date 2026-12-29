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
//! - The end of a fact added again, and its replacement by another object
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

use super::apply_edges_echo_tests::{AGAIN, LATER, open_edges, pull_from};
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

/// The writer adds the fact again at each time in `recorded`, and later ends it.
fn added_again_at<S: Records>(writer: &Device<S>, peer: &Device<S>, recorded: &[&str]) {
    let (server, _relay, _kms) = serve(&[BANK]);
    both_hold_the_fact(writer, peer, server.addr());
    let ids: Vec<String> = (1..=recorded.len()).map(|n| format!("again-{n}")).collect();
    for (id, at) in ids.iter().zip(recorded) {
        writer.record_triple(id, "s1", OLD, at);
    }
    let pushed = writer.push(server.addr());
    assert_eq!(pushed.pending_push, 0, "nothing stays queued");
    pull_from(peer, server.addr());
    assert_eq!(
        open_edges(writer),
        ids[ids.len() - 1..],
        "the writer holds it"
    );
    assert_eq!(open_edges(peer), ["theirs"], "the peer keeps the fact");

    writer
        .writer
        .triple_end(BANK, "s1", "uses", None, LATER, LATER)
        .expect("close");
    writer.push(server.addr());
    pull_from(peer, server.addr());
    assert!(open_edges(peer).is_empty(), "the end of the fact arrives");
    server.stop();
}

fn added_again_with_supersede<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    added_again_at(writer, peer, &[AGAIN]);
}

/// The first edge was recorded at `OLD` too, so its record time ends after the start of
/// the next one.
fn added_again_in_the_same_second<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    added_again_at(writer, peer, &[OLD]);
}

fn added_again_twice_in_one_second<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    added_again_at(writer, peer, &[AGAIN, AGAIN]);
}

fn replaced_by_another_object<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    both_hold_the_fact(writer, peer, server.addr());
    let (item, mut edge) = edge_of("other", "s1", AGAIN, AGAIN, AGAIN);
    edge.object = "another tool".into();
    writer
        .writer
        .commit_triple_add(&item, &edge, true, "agent")
        .expect("replace");
    writer.push(server.addr());
    pull_from(peer, server.addr());
    assert!(open_edges(peer).is_empty(), "the writer gave the fact up");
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

#[test]
fn sqlite_a_fact_added_again_in_the_same_second_stays_open_on_a_peer() {
    on_sqlite(|a| on_sqlite(|b| added_again_in_the_same_second(a, b)));
}

#[test]
fn postgres_a_fact_added_again_in_the_same_second_stays_open_on_a_peer() {
    on_postgres_pair(added_again_in_the_same_second);
}

#[test]
fn sqlite_a_fact_added_again_twice_in_one_second_stays_open_on_a_peer() {
    on_sqlite(|a| on_sqlite(|b| added_again_twice_in_one_second(a, b)));
}

#[test]
fn postgres_a_fact_added_again_twice_in_one_second_stays_open_on_a_peer() {
    on_postgres_pair(added_again_twice_in_one_second);
}

#[test]
fn sqlite_a_fact_replaced_by_another_object_ends_on_a_peer() {
    on_sqlite(|a| on_sqlite(|b| replaced_by_another_object(a, b)));
}

#[test]
fn postgres_a_fact_replaced_by_another_object_ends_on_a_peer() {
    on_postgres_pair(replaced_by_another_object);
}
