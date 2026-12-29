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
use crate::apply_fixtures::{apply_at_epoch, env, fixture};
use crate::client::client_tests::{paired_cfg, serve, sqlite};
use crate::client::{pull, push};
use crate::protocol::{ENTITY_KIND_BELIEF, OP_UPSERT, SyncMutation};
use clio_store::{BeliefStore, DekProvider, SqliteStore, Store, SyncStore};
use std::sync::Arc;

const BANKS: [&str; 5] = ["stale", "behind", "corrected", "again", "older"];

/// After every belief here was created, before any correction a test makes.
const CORRECTED_AT: &str = "2026-06-01T00:00:00Z";

/// The node under test and how a change of another node reaches it.
pub(crate) struct Receiver<'a, S> {
    pub(crate) store: &'a Arc<S>,
    addr: String,
    pulls: bool,
}

impl<S: Store + SyncStore + BeliefStore + 'static> Receiver<'_, S> {
    pub(crate) fn receive(&self, device: &str, author: &Arc<SqliteStore>, bank: &str) {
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

fn correct(store: &impl BeliefCorrect, bank: &str, context: &str) {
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

pub(crate) fn on_server<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    kms: Arc<dyn DekProvider>,
    banks: &[&str],
    cases: impl FnOnce(&Receiver<'_, S>),
) {
    let server = merging_server(
        store,
        kms,
        &banks.iter().map(|b| (*b).to_owned()).collect::<Vec<_>>(),
    );
    let addr = server.addr().to_owned();
    cases(&Receiver {
        store,
        addr,
        pulls: false,
    });
    server.stop();
}

/// The relay holds no sync key, so only the pulling node merges.
pub(crate) fn on_puller<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    banks: &[&str],
    cases: impl FnOnce(&Receiver<'_, S>),
) {
    let (server, _relay, _kms) = serve(banks);
    let addr = server.addr().to_owned();
    cases(&Receiver {
        store,
        addr,
        pulls: true,
    });
}

#[test]
fn a_server_keeps_a_corrected_context_on_sqlite() {
    on_sqlite(|store, kms| on_server(store, kms, &BANKS, stale_contexts_lose));
}

#[test]
fn a_server_keeps_a_corrected_context_on_postgres() {
    on_postgres(|store, kms| on_server(store, kms, &BANKS, stale_contexts_lose));
}

#[test]
fn a_pulling_node_keeps_a_corrected_context_on_sqlite() {
    on_sqlite(|store, _| on_puller(store, &BANKS, stale_contexts_lose));
}

#[test]
fn a_pulling_node_keeps_a_corrected_context_on_postgres() {
    on_postgres(|store, _| on_puller(store, &BANKS, stale_contexts_lose));
}

#[test]
fn a_server_takes_a_context_correction_on_sqlite() {
    on_sqlite(|store, kms| on_server(store, kms, &BANKS, corrections_arrive));
}

#[test]
fn a_server_takes_a_context_correction_on_postgres() {
    on_postgres(|store, kms| on_server(store, kms, &BANKS, corrections_arrive));
}

#[test]
fn a_pulling_node_takes_a_context_correction_on_sqlite() {
    on_sqlite(|store, _| on_puller(store, &BANKS, corrections_arrive));
}

#[test]
fn a_pulling_node_takes_a_context_correction_on_postgres() {
    on_postgres(|store, _| on_puller(store, &BANKS, corrections_arrive));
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

/// Seconds since the epoch at the start of day `n` of 2026.
const fn day(n: i64) -> i64 {
    1_767_225_600 + (n - 1) * 86_400
}

/// One record of the belief in bank `stale`, as its node sent it on `sent`.
fn record(context: &str, created_at: &str, as_of: &str, sent: &str) -> SyncMutation {
    let mut belief = author("stale", "1")
        .get_belief("stale", "bel-stale")
        .expect("read")
        .expect("belief");
    belief.context = Some(context.into());
    belief.created_at = created_at.into();
    belief.context_as_of = Some(as_of.into());
    env(
        &format!("m-{context}"),
        "stale",
        ENTITY_KIND_BELIEF,
        "bel-stale",
        OP_UPSERT,
        sent,
        "dev-a",
        serde_json::to_value(&belief).expect("json"),
    )
}

/// The context a node ends with, and the time it holds it under, when it
/// receives `records` in this order on `day`.
fn received(records: [&SyncMutation; 2], now: i64) -> (Option<String>, Option<String>) {
    let (store, _kms) = fixture();
    for m in records {
        apply_at_epoch(&store, None, m, now);
    }
    let got = store.get_belief("stale", "bel-stale").expect("read");
    let got = got.expect("belief");
    (got.context, got.context_as_of)
}

/// A first context whose times are in the future or name no instant gives way to
/// a correction on every node, whenever and in whichever order it receives them.
#[test]
fn a_correction_replaces_a_context_without_a_usable_time_on_every_node() {
    let (past, future, none) = ("2026-01-01T00:00:00Z", "2036-01-01T00:00:00Z", "zzzz");
    let corrected_at = "2026-01-03T00:00:00Z";
    for (created_at, as_of) in [
        (future, future),
        (past, future),
        (future, none),
        (none, future),
        (none, none),
        (past, none),
    ] {
        let first = record("first", created_at, as_of, "2026-01-02T00:00:00Z");
        let fix = record("corrected", created_at, corrected_at, corrected_at);
        let want = (Some("corrected".to_owned()), Some(corrected_at.to_owned()));
        for (order, now) in [
            ([&first, &fix], day(3)),
            ([&first, &fix], day(200)),
            ([&fix, &first], day(3)),
            ([&fix, &first], day(200)),
        ] {
            assert_eq!(received(order, now), want, "{created_at} {as_of} {now}");
        }
    }
}

/// A node that gets a corrected belief as a new one sends the correction on: its
/// record states a change stamp that is not before the correction.
#[test]
fn a_node_that_takes_over_a_corrected_belief_passes_the_correction_on() {
    let banks = ["older".to_owned()];
    let (first, _relay, _kms) = serve(&["older"]);
    let holder = corrected_at("older", "1", "corrected");
    push(&paired_cfg("dev-a", &holder, first.addr()), &banks).expect("push");
    let between = sqlite();
    pull(&paired_cfg("dev-b", &between, first.addr()), &banks).expect("pull");

    let (second, _relay, _kms) = serve(&["older"]);
    push(&paired_cfg("dev-b", &between, second.addr()), &banks).expect("push");
    let peer = author("older", "1");
    pull(&paired_cfg("dev-c", &peer, second.addr()), &banks).expect("pull");
    let got = peer.get_belief("older", "bel-older").expect("read");
    let got = got.expect("belief");
    assert_eq!(got.context.as_deref(), Some("corrected"));
    assert_eq!(got.context_as_of.as_deref(), Some(CORRECTED_AT));
}

/// A context created under a future time takes a correction made here.
fn a_future_creation_takes_a_correction<S>(store: &Arc<S>)
where
    S: Store + SyncStore + BeliefStore + BeliefCorrect + 'static,
{
    let future = "2099-01-01T00:00:00Z";
    let mut belief = author("stale", "1")
        .get_belief("stale", "bel-stale")
        .expect("read")
        .expect("belief");
    belief.created_at = future.into();
    store.create_belief(&belief, "seed").expect("create");
    correct(store.as_ref(), "stale", "corrected");
    let got = store.get_belief("stale", "bel-stale").expect("read");
    let at = got.expect("belief").context_as_of.expect("context time");
    assert!(at.as_str() < future, "{at}");
}

#[test]
fn a_local_correction_of_a_future_creation_is_stamped_now_on_sqlite() {
    on_sqlite(|store, _| a_future_creation_takes_a_correction(store));
}

#[test]
fn a_local_correction_of_a_future_creation_is_stamped_now_on_postgres() {
    on_postgres(|store, _| a_future_creation_takes_a_correction(store));
}
