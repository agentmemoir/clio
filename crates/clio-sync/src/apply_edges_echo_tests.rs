// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a triple close a node already holds
//! changes nothing when a pull brings it back.
//!
//! ## Owns
//! - A fact ended, then stated again from before the time of that close, through a
//!   push and a pull
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - Which edges a close from elsewhere leaves alone (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when a returning close ends an edge; they never change the close.
//!
//! Keep this module focused on returning closes.

use crate::client::client_tests::serve;
use crate::client::pull;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres, on_sqlite,
};
use clio_types::{TimeAxis, TripleQuery};

/// The time the fact is stated again, after its close.
const AGAIN: &str = "2026-04-01T00:00:00Z";

fn a_fact_stated_again_stays_open<S: Records>(device: &Device<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    device.write_triple("first", "s1", OLD, Some(RECENT));
    device.restate_triple("again", "s1", OLD, AGAIN);
    device.push(server.addr());
    pull(&device.config(server.addr()), &[BANK.to_owned()]).expect("pull");

    let fact = TripleQuery {
        bank_id: BANK.into(),
        subject: Some("s1".into()),
        predicate: Some("uses".into()),
        object: None,
        as_of: None,
        time_axis: TimeAxis::default(),
    };
    let open = || {
        let edges = device.store.query_triples(&fact).expect("query");
        edges.into_iter().map(|edge| edge.id).collect::<Vec<_>>()
    };
    assert_eq!(open(), ["again"], "after the node's own close came back");
    // A peer that ended its own edge when it took that close sends the same time.
    device.store.triple_end_peer(&fact, RECENT).expect("close");
    assert_eq!(open(), ["again"], "after a peer's copy of the close");
    server.stop();
}

#[test]
fn sqlite_a_returning_close_leaves_a_restated_fact_open() {
    on_sqlite(a_fact_stated_again_stays_open);
}

#[test]
fn postgres_a_returning_close_leaves_a_restated_fact_open() {
    on_postgres(a_fact_stated_again_stays_open);
}
