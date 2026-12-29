// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing, at the unit layer, which close a
//! packaged triple edge sends.
//!
//! ## Owns
//! - The close of an edge a peer's close ended: an identity of its own, and the first
//!   close it names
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
//! Keep this module focused on what a packaged close names.

use super::triple_mutation;
use crate::protocol::{OP_INVALIDATE, SyncMutation};
use clio_store::SyncStore as _;
use clio_types::{CloseOrigin, PeerClose, TimeAxis, TripleQuery};
use serde_json::json;

/// What a node sends for an edge that a peer's close ended; the close is itself a copy
/// of `copy_of`.
fn sent_after_a_peers_close(copy_of: Option<&CloseOrigin>) -> SyncMutation {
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
        copy_of,
    };
    store.triple_end_peer(&close).expect("close");

    let triple = subject.name("triple");
    let sent = triple_mutation(&config, &subject.bank, &triple)
        .expect("package")
        .expect("an ended edge is an outbound change");
    assert_eq!(sent.entity_id, triple, "the copy names its own edge");
    assert_eq!(
        sent.sync_mutation_id,
        super::mutation_id(&config, &triple, &sent.transaction_time, OP_INVALIDATE),
        "the copy has an id of its own"
    );
    sent
}

#[test]
fn an_edge_a_peer_ended_names_that_close() {
    assert_eq!(
        sent_after_a_peers_close(None).content_value()["copy_of"],
        json!({
            "mutation": "peer-close",
            "edge": "peer-edge",
            "at": "2026-01-03T00:00:00Z",
            "stated": "2026-01-02T00:00:00Z",
        })
    );
}

#[test]
fn a_copy_of_a_copy_names_the_first_close() {
    let first = CloseOrigin {
        mutation: "first-close".into(),
        edge: "first-edge".into(),
        at: "2026-01-02T00:00:00Z".into(),
        stated: None,
    };
    assert_eq!(
        sent_after_a_peers_close(Some(&first)).content_value()["copy_of"],
        json!(first)
    );
}
