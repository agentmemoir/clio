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
//! - The order the receiver then reads them in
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

/// A history as the day of each of its entries.
type Days = &'static [u8];

/// The history a receiver holds, the history it receives, the history it then
/// reads, and the conflicts it records.
const CASES: [(Days, Days, Days, usize); 4] = [
    // An entry older than the newest one was added.
    (&[2], &[1, 2], &[1, 2], 0),
    (&[1, 3], &[1, 2, 3], &[1, 2, 3], 0),
    // The sender is behind: the receiver holds every entry it sent.
    (&[1, 2], &[2], &[1, 2], 0),
    // Each side holds an entry the other lacks.
    (&[2, 3], &[1, 2], &[2, 3], 1),
];

fn entry(day: u8) -> ConfidenceEntry {
    ConfidenceEntry::new(
        format!("2026-01-0{day}T00:00:00Z"),
        f64::from(day) / 10.0,
        format!("ev-{day}"),
        SourceType::UserStated,
    )
    .expect("entry")
}

fn history(days: &[u8]) -> Vec<ConfidenceEntry> {
    days.iter().map(|day| entry(*day)).collect()
}

fn belief(bank: &str, days: &[u8]) -> BeliefObject {
    BeliefObject {
        id: format!("bel-{bank}"),
        bank_id: bank.into(),
        subject_id: "s1".into(),
        proposition: "user prefers oat milk".into(),
        context: None,
        context_as_of: None,
        confidence_history: history(days),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-03T00:00:00Z".into(),
    }
}

fn banks() -> Vec<String> {
    (0..CASES.len()).map(|n| format!("merge-{n}")).collect()
}

fn assert_case<S: BeliefStore + SyncStore>(store: &S, bank: &str, kept: &[u8], conflicts: usize) {
    let got = store
        .get_belief(bank, &format!("bel-{bank}"))
        .expect("read")
        .expect("belief");
    assert_eq!(got.confidence_history, history(kept), "{bank}");
    assert_eq!(
        store.conflict_list(bank, 10).expect("conflicts").len(),
        conflicts,
        "{bank}"
    );
}

/// A server that holds the sync key, so it opens and merges what a node pushes.
fn server_cases<S: Store + SyncStore + BeliefStore + 'static>(
    store: &Arc<S>,
    kms: Arc<dyn DekProvider>,
) {
    let banks = banks();
    let names: Vec<&str> = banks.iter().map(String::as_str).collect();
    let credentials = scoped_store("merge-serve", TOKEN, &names);
    let mut server: SyncServer = sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: Arc::clone(store) as Arc<dyn Store>,
        sync: Arc::clone(store) as Arc<dyn SyncStore>,
        kms,
        banks: banks.clone(),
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
    let addr = server.addr().to_owned();
    for (bank, (held, sent, kept, conflicts)) in banks.iter().zip(CASES) {
        store
            .create_belief(&belief(bank, held), "seed")
            .expect("held");
        let author = sqlite();
        author
            .create_belief(&belief(bank, sent), "seed")
            .expect("author");
        let cfg = paired_cfg("dev-a", &author, &addr);
        let status = push(&cfg, std::slice::from_ref(bank)).expect("push");
        let answered = (status[0].pending_push, status[0].dead_letter_open);
        assert_eq!(answered, (0, 0), "{bank}: the push is accepted");
        assert_case(store.as_ref(), bank, kept, conflicts);
    }
    server.stop();
}

/// A node that holds its history and pulls what another node pushed. The relay
/// holds no sync key, so only the pulling node merges.
fn pull_cases<S: Store + SyncStore + BeliefStore + 'static>(peer: &Arc<S>) {
    let banks = banks();
    let names: Vec<&str> = banks.iter().map(String::as_str).collect();
    let (server, _relay, _kms) = serve(&names);
    let addr = server.addr().to_owned();
    for (bank, (held, sent, kept, conflicts)) in banks.iter().zip(CASES) {
        let author = sqlite();
        author
            .create_belief(&belief(bank, sent), "seed")
            .expect("author");
        let banks = std::slice::from_ref(bank);
        push(&paired_cfg("dev-a", &author, &addr), banks).expect("push");
        peer.create_belief(&belief(bank, held), "seed")
            .expect("peer");
        let mut cfg = paired_cfg("dev-b", &author, &addr);
        cfg.store = Arc::clone(peer) as Arc<dyn Store>;
        cfg.sync = Arc::clone(peer) as Arc<dyn SyncStore>;
        pull(&cfg, banks).expect("pull");
        assert_case(peer.as_ref(), bank, kept, conflicts);
    }
}

/// Run `cases` on a PostgreSQL store in a schema of its own.
fn on_postgres(cases: impl FnOnce(&Arc<PostgresStore>, Arc<dyn DekProvider>)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    cases(&Arc::new(store), kms);
}

fn on_sqlite(cases: impl FnOnce(&Arc<SqliteStore>, Arc<dyn DekProvider>)) {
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
    let appended = |held: &[u8], sent: &[u8]| {
        let sent = belief("b", sent);
        match merge_position(&belief("b", held), &sent) {
            Merge::LocalAhead => Some(0),
            Merge::Extends(missing) => Some(missing.len()),
            Merge::Diverged => None,
        }
    };
    assert_eq!(appended(&[1], &[1, 1]), Some(1));
    assert_eq!(appended(&[1, 1], &[1]), Some(0));
    assert_eq!(appended(&[1, 1], &[1, 2]), None);
}
