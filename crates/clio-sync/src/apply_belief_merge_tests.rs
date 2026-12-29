// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how a receiver merges an incoming
//! confidence history with the one it holds, on a server that holds the sync key
//! and on a pulling node, on both store backends.
//!
//! ## Owns
//! - The histories a receiver appends to, keeps, or records as a conflict
//! - The context and the reading order the receiver is left with
//!
//! ## Does not own
//! - The other belief apply effects (`apply_records_tests`)
//! - What a sender queues and sends (`client_feed_tests`)
//!
//! ## Boundary
//!
//! These tests break when a merge appends, keeps or refuses differently; they
//! never change it.
//!
//! Keep this module focused on the history merge.

use crate::apply_belief_merge::{Merge, merge_position};
use crate::client::client_tests::{TOKEN, paired_cfg, paired_key, serve, sqlite};
use crate::client::{pull, push};
use crate::credential_fixtures::scoped_store;
use crate::server::{SyncServer, SyncServerOptions, sync_serve};
use clio_store::{
    BeliefStore, DekProvider, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store,
    SyncStore,
};
use clio_types::{BeliefObject, ConfidenceEntry, SourceType};
use std::sync::Arc;

/// The context the receiver holds, then the one the sender holds.
type Contexts = (Option<&'static str>, Option<&'static str>);
const NONE: Contexts = (None, None);
const SAME: Contexts = (Some("why"), Some("why"));
const CORRECTED: Contexts = (Some("corrected"), Some("first"));
const HELD_ONLY: Contexts = (Some("why"), None);

/// The history a receiver holds, the history it receives, their contexts, the
/// history it then reads, and the conflicts it records. Its context stays.
type Case = (&'static str, &'static str, Contexts, &'static str, usize);

/// A history names its entries by day; `b` is a second entry of that day.
const CASES: [Case; 11] = [
    // An entry older than the newest one was added.
    ("2", "1 2", NONE, "1 2", 0),
    ("1 3", "1 2 3", NONE, "1 2 3", 0),
    ("2", "1 2", SAME, "1 2", 0),
    // The sender is behind: the receiver holds every entry it sent.
    ("1 2", "2", NONE, "1 2", 0),
    // Each side holds an entry the other lacks.
    ("2 3", "1 2", NONE, "2 3", 1),
    // Neither history continues the other and the contexts differ.
    ("2", "1 2 3", CORRECTED, "2", 1),
    ("1 2", "2", CORRECTED, "1 2", 1),
    ("2", "1 2", HELD_ONLY, "2", 1),
    // Entries of one day are read in the order they were stored.
    ("2", "1 2 2b", NONE, "1 2 2b", 0),
    ("1b", "1 1b", NONE, "1b", 1),
    ("1 1b", "1b 1", NONE, "1 1b", 1),
];

pub(crate) fn entry(name: &str) -> ConfidenceEntry {
    let day: u8 = name.trim_end_matches('b').parse().expect("day");
    let percent = 10 * day + if name.ends_with('b') { 5 } else { 0 };
    ConfidenceEntry::new(
        format!("2026-01-0{day}T00:00:00Z"),
        f64::from(percent) / 100.0,
        format!("ev-{name}"),
        SourceType::UserStated,
    )
    .expect("entry")
}

pub(crate) fn history(names: &str) -> Vec<ConfidenceEntry> {
    names.split(' ').map(entry).collect()
}

fn belief(bank: &str, names: &str, context: Option<&str>) -> BeliefObject {
    BeliefObject {
        id: format!("bel-{bank}"),
        bank_id: bank.into(),
        subject_id: "s1".into(),
        proposition: "user prefers oat milk".into(),
        context: context.map(Into::into),
        context_as_of: None,
        confidence_history: history(names),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-03T00:00:00Z".into(),
    }
}

/// Store a belief one entry at a time, so entries of one day keep their order.
pub(crate) fn hold(store: &impl BeliefStore, bank: &str, names: &str, context: Option<&str>) {
    let mut belief = belief(bank, names, context);
    let later = belief.confidence_history.split_off(1);
    store.create_belief(&belief, "seed").expect("create");
    for entry in &later {
        store
            .append_confidence(bank, &belief.id, entry, "seed")
            .expect("append");
    }
}

fn banks() -> Vec<String> {
    (0..CASES.len()).map(|n| format!("merge-{n}")).collect()
}

/// How what `store` reads for a case differs from what the case says.
fn mismatch(store: &(impl BeliefStore + SyncStore), bank: &str, case: Case) -> Option<String> {
    let (held, sent, contexts, kept, conflicts) = case;
    let got = store
        .get_belief(bank, &format!("bel-{bank}"))
        .expect("read")
        .expect("belief");
    let found = store.conflict_list(bank, 10).expect("conflicts").len();
    let right = got.confidence_history == history(kept)
        && got.context.as_deref() == contexts.0
        && found == conflicts;
    (!right).then(|| {
        let read: Vec<&str> = got
            .confidence_history
            .iter()
            .map(|entry| entry.evidence_ref.trim_start_matches("ev-"))
            .collect();
        let context = got.context.as_deref();
        format!("{held} <- {sent} {contexts:?}: {read:?} {context:?}, {found} conflicts")
    })
}

/// A server that holds the sync key, so it opens and merges what a node pushes.
pub(crate) fn merging_server<S: Store + SyncStore + 'static>(
    store: &Arc<S>,
    kms: Arc<dyn DekProvider>,
    banks: &[String],
) -> SyncServer {
    let names: Vec<&str> = banks.iter().map(String::as_str).collect();
    let credentials = scoped_store("merge-serve", TOKEN, &names);
    let mut server: SyncServer = sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: Arc::clone(store) as Arc<dyn Store>,
        sync: Arc::clone(store) as Arc<dyn SyncStore>,
        kms,
        banks: banks.to_vec(),
        token_file: Some(credentials.path().to_path_buf()),
        dev_mode: false,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: Some(Arc::new(paired_key())),
        tls: None,
    })
    .expect("serve");
    server.keep_token_store(credentials);
    server
}

fn server_cases<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    kms: Arc<dyn DekProvider>,
) {
    let banks = banks();
    let server = merging_server(store, kms, &banks);
    let addr = server.addr().to_owned();
    let mut wrong = Vec::new();
    for (bank, case) in banks.iter().zip(CASES) {
        let (held, sent, contexts, ..) = case;
        hold(store.as_ref(), bank, held, contexts.0);
        let author = sqlite();
        hold(author.as_ref(), bank, sent, contexts.1);
        let cfg = paired_cfg("dev-a", &author, &addr);
        let status = push(&cfg, std::slice::from_ref(bank)).expect("push");
        let answered = (status[0].pending_push, status[0].dead_letter_open);
        assert_eq!(answered, (0, 0), "{bank}: the push is accepted");
        wrong.extend(mismatch(store.as_ref(), bank, case));
    }
    server.stop();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A node that holds its history and pulls what another node pushed. The relay
/// holds no sync key, so only the pulling node merges.
fn pull_cases<S: Store + SyncStore + BeliefStore + 'static>(peer: &Arc<S>) {
    let banks = banks();
    let names: Vec<&str> = banks.iter().map(String::as_str).collect();
    let (server, _relay, _kms) = serve(&names);
    let addr = server.addr().to_owned();
    let mut wrong = Vec::new();
    for (bank, case) in banks.iter().zip(CASES) {
        let (held, sent, contexts, ..) = case;
        let author = sqlite();
        hold(author.as_ref(), bank, sent, contexts.1);
        let banks = std::slice::from_ref(bank);
        push(&paired_cfg("dev-a", &author, &addr), banks).expect("push");
        hold(peer.as_ref(), bank, held, contexts.0);
        let mut cfg = paired_cfg("dev-b", &author, &addr);
        cfg.store = Arc::clone(peer) as Arc<dyn Store>;
        cfg.sync = Arc::clone(peer) as Arc<dyn SyncStore>;
        pull(&cfg, banks).expect("pull");
        wrong.extend(mismatch(peer.as_ref(), bank, case));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Run `cases` on a PostgreSQL store in a schema of its own.
pub(crate) fn on_postgres(cases: impl FnOnce(&Arc<PostgresStore>, Arc<dyn DekProvider>)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    cases(&Arc::new(store), kms);
}

pub(crate) fn on_sqlite(cases: impl FnOnce(&Arc<SqliteStore>, Arc<dyn DekProvider>)) {
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms)).expect("sqlite");
    cases(&Arc::new(store), kms);
}

#[test]
fn a_server_merges_a_pushed_history_on_sqlite() {
    on_sqlite(server_cases);
}

#[test]
fn a_server_merges_a_pushed_history_on_postgres() {
    on_postgres(server_cases);
}

#[test]
fn a_pulling_node_merges_a_relayed_history_on_sqlite() {
    on_sqlite(|peer, _| pull_cases(peer));
}

#[test]
fn a_pulling_node_merges_a_relayed_history_on_postgres() {
    on_postgres(|peer, _| pull_cases(peer));
}

#[test]
fn a_repeated_entry_counts_as_often_as_it_is_held() {
    let appended = |held: &str, sent: &str| {
        let sent = belief("b", sent, None);
        match merge_position(&belief("b", held, None), &sent) {
            Merge::LocalAhead => Some(0),
            Merge::Extends(missing) => Some(missing.len()),
            Merge::Diverged => None,
        }
    };
    assert_eq!(appended("1", "1 1"), Some(1));
    assert_eq!(appended("2", "1 2 2"), Some(2));
    assert_eq!(appended("1 1", "1"), Some(0));
    assert_eq!(appended("1 1", "1 2"), None);
    assert_eq!(appended("2 2", "1 2"), None);
}
