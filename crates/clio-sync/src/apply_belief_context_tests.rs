// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which belief context a receiver keeps
//! when the sender holds another one, on a server that holds the sync key and on
//! a pulling node, on both store backends.
//!
//! ## Owns
//! - A stale context against a corrected one, and the conflict it records
//! - A correction that reaches the receiver, and the time it is stored under
//!
//! ## Does not own
//! - Which histories merge (`apply_belief_merge_tests`)
//! - The correction itself (`clio-store` belief context tests)
//!
//! ## Boundary
//!
//! These tests break when a receiver keeps another context; they never change
//! that rule.
//!
//! Keep this module focused on the context a merge leaves.

use super::apply_belief_merge_tests::{
    entry, history, hold, merging_server, on_postgres, on_sqlite,
};
use crate::apply::ApplyOutcome;
use crate::apply_fixtures::{apply, env, fixture};
use crate::client::client_tests::{paired_cfg, serve, sqlite};
use crate::client::{pull, push};
use crate::protocol::{ENTITY_KIND_BELIEF, OP_UPSERT};
use clio_store::{BeliefStore, DekProvider, SqliteStore, Store, SyncStore};
use std::sync::Arc;

const BANKS: [&str; 5] = ["stale", "behind", "corrected", "again", "older"];

/// After every belief here was created, before any correction a test makes.
const CORRECTED_AT: &str = "2026-06-01T00:00:00Z";

/// The node under test and how a change of another node reaches it.
struct Receiver<'a, S> {
    store: &'a Arc<S>,
    addr: String,
    pulls: bool,
}

impl<S: Store + SyncStore + BeliefStore + 'static> Receiver<'_, S> {
    fn receive(&self, device: &str, author: &Arc<SqliteStore>, bank: &str) {
        let banks = [bank.to_owned()];
        let mut cfg = paired_cfg(device, author, &self.addr);
        push(&cfg, &banks).expect("push");
        if self.pulls {
            cfg = paired_cfg("dev-peer", author, &self.addr);
            cfg.store = Arc::clone(self.store) as Arc<dyn Store>;
            cfg.sync = Arc::clone(self.store) as Arc<dyn SyncStore>;
            pull(&cfg, &banks).expect("pull");
        }
    }

    fn context_time(&self, bank: &str) -> String {
        let got = self.store.get_belief(bank, &format!("bel-{bank}"));
        let got = got.expect("read").expect("belief");
        got.context_as_of.expect("context time")
    }

    fn assert_holds(&self, bank: &str, names: &str, context: &str, conflicts: usize) {
        let got = self
            .store
            .get_belief(bank, &format!("bel-{bank}"))
            .expect("read")
            .expect("belief");
        assert_eq!(got.context.as_deref(), Some(context), "{bank}: context");
        assert_eq!(got.confidence_history, history(names), "{bank}: history");
        let found = self.store.conflict_list(bank, 10).expect("conflicts");
        assert_eq!(found.len(), conflicts, "{bank}: conflicts");
    }
}

/// Two corrections of one belief need two milliseconds, because the audit row is
/// named after the time.
fn correct(store: &impl BeliefCorrect, bank: &str, context: &str) {
    std::thread::sleep(std::time::Duration::from_millis(2));
    store.correct(bank, &format!("bel-{bank}"), context);
}

/// A correction made on the node itself, as the `correct` tool makes it.
trait BeliefCorrect {
    fn correct(&self, bank: &str, id: &str, context: &str);
}

impl BeliefCorrect for SqliteStore {
    fn correct(&self, bank: &str, id: &str, context: &str) {
        self.correct_belief_context(bank, id, context, "fix", "user")
            .expect("correct");
    }
}

impl BeliefCorrect for clio_store::PostgresStore {
    fn correct(&self, bank: &str, id: &str, context: &str) {
        self.correct_belief_context(bank, id, context, "fix", "user")
            .expect("correct");
    }
}

fn author(bank: &str, names: &str) -> Arc<SqliteStore> {
    let store = sqlite();
    hold(store.as_ref(), bank, names, Some("first"));
    store
}

/// A node that took over a context corrected at [`CORRECTED_AT`].
fn corrected_at(bank: &str, names: &str, context: &str) -> Arc<SqliteStore> {
    let mut belief = author(bank, names)
        .get_belief(bank, &format!("bel-{bank}"))
        .expect("read")
        .expect("belief");
    belief.context = Some(context.into());
    belief.context_as_of = Some(CORRECTED_AT.into());
    let store = sqlite();
    store.belief_create(&belief, "sync-apply").expect("create");
    store
}

fn stale_contexts_lose<S>(at: &Receiver<'_, S>)
where
    S: Store + SyncStore + BeliefStore + BeliefCorrect + 'static,
{
    // The sender appended an entry and never saw the correction.
    hold(at.store.as_ref(), "stale", "1", Some("first"));
    correct(at.store.as_ref(), "stale", "corrected");
    at.receive("dev-a", &author("stale", "1 2"), "stale");
    at.assert_holds("stale", "1 2", "corrected", 1);

    // The sender has no entry to add either.
    hold(at.store.as_ref(), "behind", "1 2", Some("first"));
    correct(at.store.as_ref(), "behind", "second");
    let second = at.context_time("behind");
    correct(at.store.as_ref(), "behind", "corrected");
    assert!(at.context_time("behind") > second, "two in one second");
    at.receive("dev-a", &author("behind", "1"), "behind");
    at.assert_holds("behind", "1 2", "corrected", 1);

    // The receiver has the belief from a node that corrected it, and the sender
    // knows an earlier correction only.
    let ahead = author("older", "1");
    correct(ahead.as_ref(), "older", "third");
    at.receive("dev-a", &ahead, "older");
    at.receive("dev-b", &corrected_at("older", "1 2", "second"), "older");
    at.assert_holds("older", "1 2", "third", 1);
}

fn corrections_arrive<S>(at: &Receiver<'_, S>)
where
    S: Store + SyncStore + BeliefStore + BeliefCorrect + 'static,
{
    hold(at.store.as_ref(), "corrected", "1", Some("first"));
    let sender = corrected_at("corrected", "1", "corrected");
    at.receive("dev-a", &sender, "corrected");
    at.assert_holds("corrected", "1", "corrected", 0);
    assert_eq!(at.context_time("corrected"), CORRECTED_AT);

    // A correction of a correction, with a new entry, within one second.
    hold(at.store.as_ref(), "again", "1", Some("first"));
    correct(at.store.as_ref(), "again", "second");
    let sender = author("again", "1");
    correct(sender.as_ref(), "again", "second");
    correct(sender.as_ref(), "again", "third");
    sender
        .append_confidence("again", "bel-again", &entry("2"), "user")
        .expect("append");
    at.receive("dev-a", &sender, "again");
    at.assert_holds("again", "1 2", "third", 0);
}

fn on_server<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    kms: Arc<dyn DekProvider>,
    cases: impl FnOnce(&Receiver<'_, S>),
) {
    let server = merging_server(store, kms, &BANKS.map(str::to_owned));
    let addr = server.addr().to_owned();
    cases(&Receiver {
        store,
        addr,
        pulls: false,
    });
    server.stop();
}

/// The relay holds no sync key, so only the pulling node merges.
fn on_puller<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    cases: impl FnOnce(&Receiver<'_, S>),
) {
    let (server, _relay, _kms) = serve(&BANKS);
    let addr = server.addr().to_owned();
    cases(&Receiver {
        store,
        addr,
        pulls: true,
    });
}

#[test]
fn a_server_keeps_a_corrected_context_on_sqlite() {
    on_sqlite(|store, kms| on_server(store, kms, stale_contexts_lose));
}

#[test]
fn a_server_keeps_a_corrected_context_on_postgres() {
    on_postgres(|store, kms| on_server(store, kms, stale_contexts_lose));
}

#[test]
fn a_pulling_node_keeps_a_corrected_context_on_sqlite() {
    on_sqlite(|store, _| on_puller(store, stale_contexts_lose));
}

#[test]
fn a_pulling_node_keeps_a_corrected_context_on_postgres() {
    on_postgres(|store, _| on_puller(store, stale_contexts_lose));
}

#[test]
fn a_server_takes_a_context_correction_on_sqlite() {
    on_sqlite(|store, kms| on_server(store, kms, corrections_arrive));
}

#[test]
fn a_server_takes_a_context_correction_on_postgres() {
    on_postgres(|store, kms| on_server(store, kms, corrections_arrive));
}

#[test]
fn a_pulling_node_takes_a_context_correction_on_sqlite() {
    on_sqlite(|store, _| on_puller(store, corrections_arrive));
}

#[test]
fn a_pulling_node_takes_a_context_correction_on_postgres() {
    on_postgres(|store, _| on_puller(store, corrections_arrive));
}

/// A node that pulls gets its own earlier push back.
#[test]
fn a_node_keeps_its_correction_when_its_own_push_comes_back() {
    let (server, _relay, _kms) = serve(&["stale"]);
    let node = author("stale", "1");
    let cfg = paired_cfg("dev-a", &node, server.addr());
    let banks = ["stale".to_owned()];
    push(&cfg, &banks).expect("push");
    correct(node.as_ref(), "stale", "corrected");
    pull(&cfg, &banks).expect("pull");
    let got = node.get_belief("stale", "bel-stale").expect("read");
    assert_eq!(got.expect("belief").context.as_deref(), Some("corrected"));
}

/// A stamp far ahead of this clock would win over every later correction, and one
/// that names no instant orders against nothing.
#[test]
fn a_received_context_time_is_bounded_by_the_clock() {
    let sent = "2026-01-02T00:00:00Z";
    let cases = [
        ("2026-01-01T12:00:00Z", "2026-01-01T12:00:00Z"),
        ("9999-01-01T00:00:00Z", "2026-01-02T01:00:00Z"),
        ("zzzz", "2026-01-01T00:00:00Z"),
    ];
    for (n, (stamp, stored)) in cases.into_iter().enumerate() {
        let (store, _kms) = fixture();
        let source = author("stale", "1");
        let mut belief = source
            .get_belief("stale", "bel-stale")
            .expect("read")
            .expect("belief");
        belief.context_as_of = Some(stamp.into());
        let m = env(
            &format!("m-{n}"),
            "stale",
            ENTITY_KIND_BELIEF,
            "bel-stale",
            OP_UPSERT,
            sent,
            "dev-a",
            serde_json::to_value(&belief).expect("json"),
        );
        assert_eq!(apply(&store, None, &m), ApplyOutcome::Applied);
        let got = store.get_belief("stale", "bel-stale").expect("read");
        let got = got.expect("belief").context_as_of;
        assert_eq!(got.as_deref(), Some(stored), "{stamp}");
    }
}
