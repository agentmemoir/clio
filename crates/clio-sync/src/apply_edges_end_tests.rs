// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a peer ends a triple at the end the
//! writer gave it, not at the time of the command.
//!
//! ## Owns
//! - An end stated before and after the time of the close, on a peer and through its copy
//! - A later period of the fact, which an earlier end does not concern
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - How an end is stored on a row (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when a close loses the end it states; they never change the write.
//!
//! Keep this module focused on the end a close carries.

use super::apply_edges_echo_tests::{open_edges, pull_from};
use crate::client::client_tests::serve;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres_pair, on_sqlite,
};
use clio_types::TripleRecord;

/// An end after the close, and after the clock of any test run.
const FAR: &str = "2999-01-01T00:00:00Z";
/// An end between `OLD` and `RECENT`.
const EARLY: &str = "2026-02-01T00:00:00Z";
/// A start after `EARLY` and before `RECENT`.
const BETWEEN: &str = "2026-02-10T00:00:00Z";

fn edge<S: Records>(device: &Device<S>, id: &str) -> TripleRecord {
    device
        .writer
        .get_triple(BANK, id)
        .expect("read")
        .expect("edge")
}

/// The writer ends the fact at `until` with a command at `RECENT`.
fn end_at<S: Records>(writer: &Device<S>, until: &str, addr: &str) {
    writer.record_triple("first", "s1", OLD, OLD);
    writer
        .writer
        .triple_end(BANK, "s1", "uses", None, until, RECENT)
        .expect("close");
    writer.push(addr);
}

fn the_stated_end_travels<S: Records>(writer: &Device<S>, peer: &Device<S>, until: &str) {
    let (server, _relay, _kms) = serve(&[BANK]);
    end_at(writer, until, server.addr());
    peer.record_triple("theirs", "s1", OLD, OLD);
    pull_from(peer, server.addr());
    let ends = |edge: TripleRecord| (edge.valid_until, edge.tx_until);
    let expected = (Some(until.to_owned()), Some(RECENT.to_owned()));
    assert_eq!(ends(edge(writer, "first")), expected);
    assert_eq!(ends(edge(peer, "theirs")), expected);
    // A node that gets only the peer's copy.
    let (copies, _relay, _kms) = serve(&[BANK]);
    peer.push(copies.addr());
    on_sqlite(|third| {
        third.record_triple("third", "s1", OLD, OLD);
        pull_from(third, copies.addr());
        assert_eq!(ends(edge(third, "third")), expected);
    });
    copies.stop();
    server.stop();
}

fn a_later_end<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    the_stated_end_travels(writer, peer, FAR);
    assert_eq!(open_edges(peer), ["theirs"], "the fact still holds");
}

fn an_earlier_end<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    the_stated_end_travels(writer, peer, EARLY);
}

fn a_later_period<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    end_at(writer, EARLY, server.addr());
    peer.record_triple("theirs", "s1", BETWEEN, BETWEEN);
    pull_from(peer, server.addr());
    assert_eq!(open_edges(peer), ["theirs"]);
    server.stop();
}

#[test]
fn sqlite_a_peer_keeps_an_end_after_the_close() {
    on_sqlite(|a| on_sqlite(|b| a_later_end(a, b)));
}

#[test]
fn postgres_a_peer_keeps_an_end_after_the_close() {
    on_postgres_pair(a_later_end);
}

#[test]
fn sqlite_a_peer_keeps_an_end_before_the_close() {
    on_sqlite(|a| on_sqlite(|b| an_earlier_end(a, b)));
}

#[test]
fn postgres_a_peer_keeps_an_end_before_the_close() {
    on_postgres_pair(an_earlier_end);
}

#[test]
fn sqlite_an_earlier_end_leaves_a_later_period_open_on_a_peer() {
    on_sqlite(|a| on_sqlite(|b| a_later_period(a, b)));
}

#[test]
fn postgres_an_earlier_end_leaves_a_later_period_open_on_a_peer() {
    on_postgres_pair(a_later_period);
}
