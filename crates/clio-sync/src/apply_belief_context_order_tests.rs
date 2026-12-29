// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that the order in which records of one
//! belief arrive does not decide its context, on a server that holds the sync key
//! and on a pulling node, on both store backends.
//!
//! ## Owns
//! - Every order of several corrections and an uncorrected copy
//! - A first context that reaches a belief stored without one
//!
//! ## Does not own
//! - The order itself (`clio-store` belief context order)
//! - Which histories merge (`apply_belief_merge_tests`)
//!
//! ## Boundary
//!
//! These tests break when two nodes with the same records end with two contexts;
//! they never change which one stays.
//!
//! Keep this module focused on the order of arrival.

use super::apply_belief_context_tests::{Receiver, on_puller, on_server};
use super::apply_belief_merge_tests::{history, hold, on_postgres, on_sqlite};
use crate::apply_fixtures::{apply, env, fixture};
use crate::client::client_tests::sqlite;
use crate::protocol::{ENTITY_KIND_BELIEF, OP_UPSERT, SyncMutation};
use clio_store::{BeliefStore, SqliteStore, Store, SyncStore};
use std::sync::Arc;

/// Later than every correction here, and than now.
const FUTURE: &str = "2036-01-01T00:00:00Z";
const LATEST: &str = "2026-06-03T00:00:00Z";

/// The confidence entries, the context and the time of its correction that each
/// node sends. The first has an entry more and never saw a correction. The next
/// corrected the context and then corrected it back.
const NODES: [(&str, &str, Option<&str>); 4] = [
    ("1 2", "first", None),
    ("1", "first", Some(LATEST)),
    ("1", "other", Some("2026-06-02T00:00:00Z")),
    ("1", "again", Some(LATEST)),
];

/// Every order of the nodes.
fn orders() -> Vec<[usize; 4]> {
    let mut all = Vec::new();
    for n in 0..4_usize.pow(4) {
        let order = [n / 64, n / 16 % 4, n / 4 % 4, n % 4];
        if (0..4).all(|node| order.contains(&node)) {
            all.push(order);
        }
    }
    all
}

/// A node that holds the belief of every bank as `NODES` describes it.
fn node(
    banks: &[&str],
    (names, context, corrected): (&str, &str, Option<&str>),
) -> Arc<SqliteStore> {
    let (seed, store) = (sqlite(), sqlite());
    for bank in banks {
        hold(seed.as_ref(), bank, names, Some(context));
        let belief = seed.get_belief(bank, &format!("bel-{bank}")).expect("read");
        let mut belief = belief.expect("belief");
        belief.created_at = FUTURE.into();
        belief.context_as_of = corrected.map(Into::into);
        store.belief_create(&belief, "sync-apply").expect("create");
    }
    store
}

fn every_order_ends_alike<S>(at: &Receiver<'_, S>, banks: &[&str])
where
    S: Store + SyncStore + BeliefStore + 'static,
{
    let nodes = NODES.map(|sent| node(banks, sent));
    let mut wrong = Vec::new();
    for (bank, order) in banks.iter().zip(orders()) {
        for n in order {
            at.receive(&format!("dev-{n}"), &nodes[n], bank);
        }
        let got = at.store.get_belief(bank, &format!("bel-{bank}"));
        let got = got.expect("read").expect("belief");
        assert_eq!(got.confidence_history, history("1 2"), "{order:?}");
        let conflicts = at.store.conflict_list(bank, 10).expect("conflicts");
        let ends = (got.context.as_deref(), got.context_as_of.as_deref());
        if ends != (Some("first"), Some(LATEST)) || conflicts.is_empty() {
            wrong.push(format!(
                "{order:?}: {ends:?}, {} conflicts",
                conflicts.len()
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Run `case` with one bank for each order.
fn with_banks(case: impl FnOnce(&[&str])) {
    let names: Vec<String> = (0..orders().len()).map(|n| format!("order-{n}")).collect();
    assert_eq!(names.len(), 24);
    case(&names.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_server_ends_with_one_context_in_every_order_on_sqlite() {
    with_banks(|banks| {
        on_sqlite(|store, kms| {
            on_server(store, kms, banks, |at| every_order_ends_alike(at, banks));
        });
    });
}

#[test]
fn a_server_ends_with_one_context_in_every_order_on_postgres() {
    with_banks(|banks| {
        on_postgres(|store, kms| {
            on_server(store, kms, banks, |at| every_order_ends_alike(at, banks));
        });
    });
}

#[test]
fn a_pulling_node_ends_with_one_context_in_every_order_on_sqlite() {
    with_banks(|banks| {
        on_sqlite(|store, _| on_puller(store, banks, |at| every_order_ends_alike(at, banks)));
    });
}

#[test]
fn a_pulling_node_ends_with_one_context_in_every_order_on_postgres() {
    with_banks(|banks| {
        on_postgres(|store, _| on_puller(store, banks, |at| every_order_ends_alike(at, banks)));
    });
}

/// A record of the belief in bank `late`, created on another node at `created_at`.
fn record(context: &str, created_at: &str, corrected: Option<&str>) -> SyncMutation {
    let sent = corrected.unwrap_or("2026-01-02T00:00:00Z");
    let belief = node(&["late"], ("1", context, corrected));
    let belief = belief.get_belief("late", "bel-late").expect("read");
    let mut belief = belief.expect("belief");
    belief.created_at = created_at.into();
    if corrected.is_none() {
        belief.context_as_of = Some(created_at.into());
    }
    let content = serde_json::to_value(&belief).expect("json");
    let id = format!("m-{context}");
    let (kind, op) = (ENTITY_KIND_BELIEF, OP_UPSERT);
    env(&id, "late", kind, "bel-late", op, sent, "dev-a", content)
}

/// A belief stored without a context takes a first one that was never corrected,
/// whatever creation time that states, and holds it as such.
#[test]
fn a_first_context_for_a_stored_belief_gives_way_to_a_correction() {
    for created_at in [FUTURE, "zzzz"] {
        let (store, _kms) = fixture();
        hold(store.as_ref(), "late", "1", None);
        let read = || {
            let got = store.get_belief("late", "bel-late").expect("read");
            let got = got.expect("belief");
            (got.context, got.context_as_of, got.created_at)
        };
        apply(&store, None, &record("first", created_at, None));
        let (context, as_of, own) = read();
        assert_eq!(context.as_deref(), Some("first"), "{created_at}");
        assert_eq!(as_of, Some(own), "{created_at}: never corrected");
        apply(&store, None, &record("fixed", created_at, Some(LATEST)));
        let (context, as_of, _) = read();
        assert_eq!(context.as_deref(), Some("fixed"), "{created_at}");
        assert_eq!(as_of.as_deref(), Some(LATEST), "{created_at}");
    }
}
