// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a node's copy of a triple close still
//! reaches other nodes after the close itself was erased.
//!
//! ## Owns
//! - An erasure of the first node's subject on the serving node, before and after the
//!   second node pushes its copy
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - A copy that meets a fact stated again (`apply_edges_echo_tests`)
//! - Which sync copies an erasure blanks (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when a serving node drops a copy, or an erasure takes the copy of
//! another subject; they never change what an erasure covers.
//!
//! Keep this module focused on copies that outlive the close they came from.

use super::apply_edges_echo_tests::{AGAIN, open_edges, pull_from};
use crate::client::client_tests::serve;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres_pair, on_sqlite, serve_keyed,
};
use clio_store::{ERASED_SYNC_PAYLOAD, SubjectEraseSpec};

fn close_the_fact<S: Records>(first: &Device<S>) {
    first.record_triple_of("subject-a", "first", "s1", OLD, OLD);
    first
        .writer
        .triple_end(BANK, "s1", "uses", None, RECENT, RECENT)
        .expect("close");
}

/// A node with an open edge of its own takes the close from `from` and pushes its copy
/// to `to`; `between` runs before the push.
fn send_a_copy(from: &str, to: &str, between: impl FnOnce()) {
    on_sqlite(|second| {
        second.record_triple_of("subject-b", "second", "s1", OLD, AGAIN);
        pull_from(second, from);
        assert!(open_edges(second).is_empty(), "the second node takes it");
        between();
        let pushed = second.push(to);
        assert!(pushed.refused_rows.is_empty(), "the copy is taken");
    });
}

pub(super) fn erase_the_first_subject<S: Records>(node: &Device<S>) {
    node.store
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: "subject-a",
            request_id: "r-1",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-09-17T11:00:00Z",
            salt: &rand::random::<[u8; 32]>(),
            slot: None,
            banks: None,
        })
        .expect("erase");
}

/// A third node with an open edge of its own pulls from `addr`.
fn assert_the_close_arrives<S: Records>(third: &Device<S>, addr: &str) {
    third.record_triple_of("subject-c", "third", "s1", OLD, AGAIN);
    pull_from(third, addr);
    assert!(open_edges(third).is_empty(), "the third node takes it");
}

fn erased_closes<S: Records>(node: &Device<S>) -> usize {
    let rows = node.store.journal_list_since(BANK, 0, 10).expect("journal");
    rows.iter()
        .filter(|row| row.entity_kind == "triple")
        .filter(|row| row.content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD))
        .count()
}

fn an_erasure_before_the_copy<S: Records>(hub: &Device<S>, third: &Device<S>) {
    let server = serve_keyed(&hub.store);
    on_sqlite(|first| {
        close_the_fact(first);
        first.push(server.addr());
    });
    send_a_copy(server.addr(), server.addr(), || {
        erase_the_first_subject(hub);
        assert_eq!(erased_closes(hub), 1, "the first close is erased");
    });
    assert_the_close_arrives(third, server.addr());
    server.stop();
}

fn an_erasure_after_the_copy<S: Records>(hub: &Device<S>, third: &Device<S>) {
    let server = serve_keyed(&hub.store);
    on_sqlite(|first| {
        close_the_fact(first);
        first.push(server.addr());
    });
    send_a_copy(server.addr(), server.addr(), || {});
    erase_the_first_subject(hub);
    assert_eq!(erased_closes(hub), 1, "the first close is erased");
    assert_the_close_arrives(third, server.addr());
    server.stop();
}

/// The serving node is the first node, which holds the edge the close names.
fn an_erasure_on_the_first_node<S: Records>(first: &Device<S>, third: &Device<S>) {
    let (relay, _store, _kms) = serve(&[BANK]);
    close_the_fact(first);
    first.push(relay.addr());
    let node = serve_keyed(&first.store);
    send_a_copy(relay.addr(), node.addr(), || {});
    erase_the_first_subject(first);
    assert_the_close_arrives(third, node.addr());
    node.stop();
    relay.stop();
}

#[test]
fn sqlite_a_close_erased_before_its_copy_arrives_still_reaches_a_third_node() {
    on_sqlite(|hub| on_sqlite(|third| an_erasure_before_the_copy(hub, third)));
}

#[test]
fn postgres_a_close_erased_before_its_copy_arrives_still_reaches_a_third_node() {
    on_postgres_pair(an_erasure_before_the_copy);
}

#[test]
fn sqlite_a_close_erased_after_its_copy_arrived_still_reaches_a_third_node() {
    on_sqlite(|hub| on_sqlite(|third| an_erasure_after_the_copy(hub, third)));
}

#[test]
fn postgres_a_close_erased_after_its_copy_arrived_still_reaches_a_third_node() {
    on_postgres_pair(an_erasure_after_the_copy);
}

#[test]
fn sqlite_an_erasure_on_the_first_node_keeps_the_copy_of_its_close() {
    on_sqlite(|first| on_sqlite(|third| an_erasure_on_the_first_node(first, third)));
}

#[test]
fn postgres_an_erasure_on_the_first_node_keeps_the_copy_of_its_close() {
    on_postgres_pair(an_erasure_on_the_first_node);
}
