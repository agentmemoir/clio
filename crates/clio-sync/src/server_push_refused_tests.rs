// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what the push route stores for a
//! mutation it refuses: a dead letter without the mutation's content, under
//! the per-bank limit, on both store backends.
//!
//! ## Owns
//! - The content-free record of every refusal kind the route has
//! - The per-bank row and byte limits seen through real pushes
//! - The acceptance of a valid push of an id that was refused before
//!
//! ## Does not own
//! - The store statement that holds the limit (`refused_push_tests`)
//! - Client-side dead letters, which keep their envelope
//!   (`apply_dead_letter_tests`)
//!
//! ## Boundary
//!
//! These tests break when a refused push stores more, or less, than its
//! content-free record; they never change the route.
//!
//! Keep this module focused on what a refused push stores.

use crate::apply_fixtures::{env, item_value};
use crate::client::client_tests::paired_key;
use crate::credential_fixtures::{Scratch, record_as, secret, unique_name};
use crate::denial_fixtures::FakeDenial;
use crate::protocol::{
    ENTITY_KIND_ITEM, OP_UPSERT, REASON_ERASED_SUBJECT, REASON_MALFORMED, REASON_MALFORMED_STAMP,
    REASON_STALE_ENVELOPE, REASON_UNAUTHORIZED_BANK, SyncContent, SyncMutation,
};
use crate::server::server_tests::{http, push_body, sqlite};
use crate::server::{SyncServer, SyncServerOptions, sync_serve_with_denial};
use clio_store::{
    DeadLetterStatus, DekProvider, ErasureDenial, LocalDevKms, PostgresStore, Store,
    SyncDeadLetterRow, SyncStore,
};
use clio_types::Actor;
use serde_json::{Value, json};
use std::sync::Arc;

/// The per-bank limits, as literals so a change of either is a visible choice.
const ROW_LIMIT: usize = 2_000;
const BYTE_LIMIT: usize = 2 * 1024 * 1024;

/// Text only a mutation's own content carries.
const CONTENT: &str = "refused-content-7f3a";

/// A stamp any freshness window refuses.
const OLD_STAMP: &str = "2026-01-01T00:00:00Z";

/// A server with a sync key, a freshness window and a denial authority, on a
/// bank name no other test uses, so a shared Postgres database stays usable.
struct Peer<S> {
    server: SyncServer,
    store: Arc<S>,
    bank: String,
    token: String,
    _scratch: Scratch,
}

fn serve_on<S: Store + SyncStore + 'static>(store: Arc<S>, kms: Arc<dyn DekProvider>) -> Peer<S> {
    let bank = unique_name("refused-bank");
    let token = secret("t");
    let scratch = Scratch::new("push-refused");
    scratch.write(&[record_as(
        "client-refused",
        &token,
        Actor::Harness,
        &[bank.as_str()],
    )]);
    let denial = FakeDenial::new("fp-1");
    denial.deny("s-erased", &[bank.as_str()]);
    let server = sync_serve_with_denial(
        SyncServerOptions {
            bind: "127.0.0.1:0".into(),
            store: Arc::clone(&store) as Arc<dyn Store>,
            sync: Arc::clone(&store) as Arc<dyn SyncStore>,
            kms,
            banks: vec![bank.clone()],
            token_file: Some(scratch.path().to_path_buf()),
            dev_mode: false,
            allow_public_bind: false,
            ttl_secs: None,
            deadline_secs: None,
            max_envelope_skew_secs: Some(300),
            device_id: "srv-1".into(),
            sync_key: Some(Arc::new(paired_key())),
            tls: None,
        },
        denial as Arc<dyn ErasureDenial>,
    )
    .expect("serve");
    Peer {
        server,
        store,
        bank,
        token,
        _scratch: scratch,
    }
}

fn postgres() -> (Arc<PostgresStore>, Arc<dyn DekProvider>) {
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(&url, Arc::clone(&kms)).expect("postgres");
    (Arc::new(store), kms)
}

impl<S: Store + SyncStore + 'static> Peer<S> {
    /// An id no other bank uses: the dead-letter key is the id alone.
    fn id(&self, name: &str) -> String {
        format!("{}-{name}", self.bank)
    }

    /// One plaintext item mutation whose gist carries [`CONTENT`].
    fn plain(&self, name: &str, subject: &str, stamp: &str) -> SyncMutation {
        let item = self.id(&format!("i-{name}"));
        let content = item_value(&self.bank, &item, subject, stamp, CONTENT);
        env(
            &self.id(name),
            &self.bank,
            ENTITY_KIND_ITEM,
            &item,
            OP_UPSERT,
            stamp,
            "dev-a",
            content,
        )
    }

    /// The same mutation sealed under the peer's key.
    fn sealed(&self, name: &str, subject: &str, stamp: &str) -> SyncMutation {
        seal(self.plain(name, subject, stamp))
    }

    fn push(&self, mutations: &[SyncMutation]) -> Value {
        let (status, ack) = http(
            self.server.addr(),
            "POST",
            "/sync/push",
            Some(&self.token),
            Some(&push_body(&self.bank, mutations)),
        );
        assert_eq!(status, 200, "{ack}");
        ack
    }

    fn last_refusal(&self) -> String {
        crate::apply::last_stale_refusal(self.store.as_ref())
            .expect("status")
            .expect("a refusal is recorded")
    }

    fn open_rows(&self) -> Vec<SyncDeadLetterRow> {
        self.store
            .dead_letter_list(&self.bank, DeadLetterStatus::Open, 10 * ROW_LIMIT)
            .expect("dead letters")
    }
}

fn seal(m: SyncMutation) -> SyncMutation {
    let content = m.content_value().clone();
    crate::envelope_fixtures::seal_content_for(m, &paired_key(), &content)
}

fn stored_bytes(row: &SyncDeadLetterRow) -> usize {
    row.sync_mutation_id.len() + row.detail.len() + row.envelope_json.len()
}

/// Past the row limit a refusal is still answered, and nothing more is stored.
fn refused_pushes_stop_at_the_limit<S: Store + SyncStore + 'static>(peer: &Peer<S>) {
    let now = crate::clock::now_utc();
    let names: Vec<String> = (0..ROW_LIMIT + 200).map(|n| format!("m-{n}")).collect();
    for batch in names.chunks(200) {
        let mutations: Vec<_> = batch.iter().map(|n| peer.plain(n, "s-1", &now)).collect();
        let ack = peer.push(&mutations);
        let ids: Vec<_> = batch.iter().map(|n| peer.id(n)).collect();
        assert_eq!(ack["rejected"], json!(ids), "every refusal is answered");
    }
    let rows = peer.open_rows();
    let bytes: usize = rows.iter().map(stored_bytes).sum();
    let with_content = rows
        .iter()
        .filter(|row| format!("{row:?}").contains(CONTENT))
        .count();
    assert_eq!(
        (rows.len(), bytes <= BYTE_LIMIT, with_content),
        (ROW_LIMIT, true, 0),
        "rows, bytes within the limit ({bytes}), and rows that hold content"
    );
    // A freshness refusal past the limit stores no row and is still counted.
    let ack = peer.push(&[peer.sealed("late", "s-1", OLD_STAMP)]);
    assert_eq!(ack["rejected"], json!([peer.id("late")]), "{ack}");
    let count = crate::apply::stale_refused(peer.store.as_ref(), &peer.bank);
    assert_eq!(
        (count.expect("count"), peer.open_rows().len()),
        (1, ROW_LIMIT)
    );
    assert!(peer.last_refusal().contains(&peer.id("late")));
    // One id refused while there was room, one refused past the limit.
    for name in ["m-0", "m-2199"] {
        let ack = peer.push(&[peer.sealed(name, "s-1", &now)]);
        assert_eq!(ack["accepted"], json!([peer.id(name)]), "{ack}");
        let item = peer.id(&format!("i-{name}"));
        let stored = peer.store.get_memory_item(&peer.bank, &item);
        assert!(stored.expect("read").is_some(), "the valid push applies");
    }
    peer.server.stop();
}

/// Every refusal the route has keeps its reason and none of the content.
fn every_refusal_keeps_no_content<S: Store + SyncStore + 'static>(peer: &Peer<S>) {
    let now = crate::clock::now_utc();
    let mut elsewhere = peer.plain("bank", "s-1", &now);
    elsewhere.bank = "b-unreachable".into();
    let mut invalid = peer.plain("invalid", "s-1", &now);
    if let SyncContent::Plain(content) = &mut invalid.content {
        // A decode error quotes the value it could not read.
        content["kind"] = json!(CONTENT);
    }
    let mut bad_field = peer.plain("field", "s-1", &now);
    if let SyncContent::Plain(content) = &mut bad_field.content {
        content["updated_at"] = json!(CONTENT);
    }
    let cases = [
        (elsewhere, REASON_UNAUTHORIZED_BANK),
        (peer.plain("plain", "s-1", &now), REASON_MALFORMED),
        (
            peer.sealed("erased", "s-erased", &now),
            REASON_ERASED_SUBJECT,
        ),
        (
            peer.sealed("stale", "s-1", OLD_STAMP),
            REASON_STALE_ENVELOPE,
        ),
        (peer.sealed("stamp", "s-1", CONTENT), REASON_MALFORMED_STAMP),
        (seal(bad_field), REASON_MALFORMED_STAMP),
        (seal(invalid), REASON_MALFORMED),
    ];
    let mutations: Vec<_> = cases.iter().map(|(m, _)| m.clone()).collect();
    let ack = peer.push(&mutations);
    assert_eq!(ack["accepted"], json!([]), "{ack}");
    let rows = peer.open_rows();
    for (m, reason) in &cases {
        let row = rows
            .iter()
            .find(|row| row.sync_mutation_id == m.sync_mutation_id)
            .unwrap_or_else(|| panic!("{} is recorded", m.sync_mutation_id));
        assert_eq!(row.reason_code, *reason, "{row:?}");
        assert!(!format!("{row:?}").contains(CONTENT), "{row:?}");
        let envelope: Value = serde_json::from_str(&row.envelope_json).expect("valid JSON");
        assert!(envelope.get("content").is_none(), "{row:?}");
    }
    let status = crate::apply::last_stale_refusal(peer.store.as_ref()).expect("status");
    assert!(!status.unwrap_or_default().contains(CONTENT));
    peer.server.stop();
}

/// A long mutation id is the sender's text too, so it meets the byte limit.
fn a_long_id_meets_the_byte_limit<S: Store + SyncStore + 'static>(peer: &Peer<S>) {
    let now = crate::clock::now_utc();
    let mut long = peer.plain("long", "s-1", &now);
    long.sync_mutation_id = "x".repeat(BYTE_LIMIT);
    let ack = peer.push(std::slice::from_ref(&long));
    assert_eq!(ack["rejected"], json!([long.sync_mutation_id]));
    assert_eq!(peer.open_rows().len(), 0, "past the byte limit: not stored");
    // The status line of a freshness refusal names the id, cut to 512 bytes.
    let mut stale = peer.sealed("long", "s-1", OLD_STAMP);
    stale.sync_mutation_id = "z".repeat(BYTE_LIMIT);
    peer.push(&[stale]);
    let line = peer.last_refusal();
    assert_eq!(line.matches('z').count(), 512, "{} bytes", line.len());
    peer.server.stop();
}

#[test]
fn refused_pushes_stop_at_the_limit_on_sqlite() {
    let (store, kms) = sqlite();
    refused_pushes_stop_at_the_limit(&serve_on(store, kms));
}

#[test]
fn refused_pushes_stop_at_the_limit_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let (store, kms) = postgres();
    refused_pushes_stop_at_the_limit(&serve_on(store, kms));
}

#[test]
fn every_refusal_keeps_no_content_on_sqlite() {
    let (store, kms) = sqlite();
    every_refusal_keeps_no_content(&serve_on(store, kms));
}

#[test]
fn every_refusal_keeps_no_content_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let (store, kms) = postgres();
    every_refusal_keeps_no_content(&serve_on(store, kms));
}

#[test]
fn a_long_id_meets_the_byte_limit_on_sqlite() {
    let (store, kms) = sqlite();
    a_long_id_meets_the_byte_limit(&serve_on(store, kms));
}

#[test]
fn a_long_id_meets_the_byte_limit_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let (store, kms) = postgres();
    a_long_id_meets_the_byte_limit(&serve_on(store, kms));
}
