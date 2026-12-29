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
//! - A copy sent by a peer whose own edge has another end or a later record time
//! - Two closes of the fact that state the same end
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

use super::apply_edges_echo_tests::{AGAIN, LATER, open_edges, pull_from};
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

fn ends(edge: TripleRecord) -> (Option<String>, Option<String>) {
    (edge.valid_until, edge.tx_until)
}

fn at(end: &str, recorded: &str) -> (Option<String>, Option<String>) {
    (Some(end.to_owned()), Some(recorded.to_owned()))
}

/// The peer's edge begins after the end the writer gives, so it keeps its own end.
fn a_copy_from_a_peer_with_an_end_of_its_own<S: Records>(peer: &Device<S>, third: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    on_sqlite(|writer| end_at(writer, EARLY, server.addr()));
    peer.state_triple("theirs", "s1", BETWEEN, AGAIN, OLD);
    pull_from(peer, server.addr());
    assert_eq!(ends(edge(peer, "theirs")), at(AGAIN, RECENT), "it keeps it");
    let (copies, _relay, _kms) = serve(&[BANK]);
    peer.push(copies.addr());
    third.record_triple("third", "s1", OLD, OLD);
    pull_from(third, copies.addr());
    assert_eq!(ends(edge(third, "third")), at(EARLY, RECENT));
    copies.stop();
    server.stop();
}

/// The peer recorded its edge after the close, so its copy travels at a later time. The
/// third node recorded a later period in between.
fn a_copy_recorded_later<S: Records>(peer: &Device<S>, third: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    on_sqlite(|writer| end_at(writer, EARLY, server.addr()));
    peer.record_triple("theirs", "s1", OLD, LATER);
    pull_from(peer, server.addr());
    let (copies, _relay, _kms) = serve(&[BANK]);
    peer.push(copies.addr());
    third.state_triple("third", "s1", BETWEEN, FAR, AGAIN);
    pull_from(third, copies.addr());
    assert_eq!(open_edges(third), ["third"]);
    assert_eq!(edge(third, "third").tx_until, None);
    copies.stop();
    server.stop();
}

/// The fact ends, is stated again on both nodes, and ends again at the same stated end.
fn one_end_stated_twice<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    end_at(writer, FAR, server.addr());
    peer.record_triple("theirs", "s1", OLD, OLD);
    pull_from(peer, server.addr());
    assert_eq!(ends(edge(peer, "theirs")), at(FAR, RECENT));
    writer.record_triple("again", "s1", OLD, AGAIN);
    peer.record_triple("theirs-again", "s1", OLD, AGAIN);
    writer
        .writer
        .triple_end(BANK, "s1", "uses", None, FAR, LATER)
        .expect("close");
    writer.push(server.addr());
    pull_from(peer, server.addr());
    assert_eq!(ends(edge(peer, "theirs-again")), at(FAR, LATER));
    server.stop();
}

/// Two nodes write an edge with one stated end and never close it, so each travels at it.
fn one_end_written_twice<S: Records>(writer: &Device<S>, peer: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    writer.state_triple("first", "s1", OLD, RECENT, OLD);
    writer.push(server.addr());
    peer.record_triple("theirs", "s1", OLD, OLD);
    pull_from(peer, server.addr());
    assert_eq!(ends(edge(peer, "theirs")), at(RECENT, RECENT));
    peer.record_triple("theirs-again", "s1", OLD, BETWEEN);
    on_sqlite(|other| {
        other.state_triple("again", "s1", OLD, RECENT, BETWEEN);
        other.push(server.addr());
    });
    pull_from(peer, server.addr());
    assert_eq!(ends(edge(peer, "theirs-again")), at(RECENT, RECENT));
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

#[test]
fn sqlite_a_copy_gives_the_end_of_the_first_close() {
    on_sqlite(|a| on_sqlite(|b| a_copy_from_a_peer_with_an_end_of_its_own(a, b)));
}

#[test]
fn postgres_a_copy_gives_the_end_of_the_first_close() {
    on_postgres_pair(a_copy_from_a_peer_with_an_end_of_its_own);
}

#[test]
fn sqlite_a_copy_recorded_later_leaves_a_later_period_open() {
    on_sqlite(|a| on_sqlite(|b| a_copy_recorded_later(a, b)));
}

#[test]
fn postgres_a_copy_recorded_later_leaves_a_later_period_open() {
    on_postgres_pair(a_copy_recorded_later);
}

#[test]
fn sqlite_a_second_close_with_the_same_stated_end_ends_the_open_edge() {
    on_sqlite(|a| on_sqlite(|b| one_end_stated_twice(a, b)));
}

#[test]
fn postgres_a_second_close_with_the_same_stated_end_ends_the_open_edge() {
    on_postgres_pair(one_end_stated_twice);
}

#[test]
fn sqlite_a_second_edge_with_the_same_stated_end_ends_the_open_edge() {
    on_sqlite(|a| on_sqlite(|b| one_end_written_twice(a, b)));
}

#[test]
fn postgres_a_second_edge_with_the_same_stated_end_ends_the_open_edge() {
    on_postgres_pair(one_end_written_twice);
}
