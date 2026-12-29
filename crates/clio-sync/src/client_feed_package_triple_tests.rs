// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing, at the unit layer, which close a
//! packaged triple edge sends.
//!
//! ## Owns
//! - The close of an edge a peer's close ended: sent again as that close
//!
//! ## Does not own
//! - The pushes and pulls that carry it (`apply_edges_echo_tests`)
//! - The subject a close names and its duplicate rule
//!   (`client_feed_package_tests`)
//!
//! ## Boundary
//!
//! Changes to how a triple close is named on the wire should normally require
//! changes here.
//!
//! Keep this module focused on the identity of a packaged close.

use super::triple_mutation;
use clio_store::SyncStore as _;
use clio_types::{PeerClose, TimeAxis, TripleQuery};
use serde_json::json;

/// A node that holds the close a peer sent drops the copy by its identity, so the
/// copy keeps that close's id, edge and times.
#[test]
fn an_edge_a_peer_ended_sends_that_close_again() {
    let (store, _kms) = crate::apply_fixtures::fixture();
    let subject = crate::copy_owner_fixtures::Subject::seed(store.as_ref());
    let mut config = crate::client_feed_package_fixtures::plain_cfg();
    config.store = store.clone();
    config.sync = store.clone();
    let fact = TripleQuery {
        bank_id: subject.bank.clone(),
        subject: Some("svc".into()),
        predicate: Some("uses".into()),
        object: None,
        as_of: None,
        time_axis: TimeAxis::default(),
    };
    let close = PeerClose {
        fact: &fact,
        mutation: "peer-close",
        edge: "peer-edge",
        at: "2026-01-03T00:00:00Z",
        stated: Some("2026-01-02T00:00:00Z"),
    };
    store.triple_end_peer(&close).expect("close");

    let sent = triple_mutation(&config, &subject.bank, &subject.name("triple"))
        .expect("package")
        .expect("an ended edge is an outbound change");

    assert_eq!(
        (sent.sync_mutation_id.as_str(), sent.entity_id.as_str()),
        ("peer-close", "peer-edge")
    );
    assert_eq!(sent.transaction_time, "2026-01-03T00:00:00Z");
    assert_eq!(
        sent.content_value().get("closed_at"),
        Some(&json!("2026-01-02T00:00:00Z"))
    );
}
