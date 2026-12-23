// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the receive policy for plaintext content: a node
//! configured with a sync key is sealed, and a node with no key cannot verify a
//! plaintext row, so both refuse one before it has any effect.
//!
//! ## Owns
//! - The refusal of a plaintext discard, invalidate, and denial carrier at a
//!   sealed and at a keyless node, and the no-effect assertions that go with
//!   each
//! - The remedy the keyless refusal names, so an operator can act on it
//! - The send side: a keyless export is refused before any connection
//!
//! ## Does not own
//! - The envelope binding of a sealed row (`client_envelope_tests`)
//! - The wording of the refusal reasons (`client_refusal_tests`)
//!
//! ## Boundary
//!
//! These tests break when the plaintext receive policy changes; they never
//! change it.
//!
//! Keep this module focused on the plaintext receive policy.
//!
//! A plaintext row is planted in the relay's journal with the server's own
//! journal write rather than pushed: the push route refuses plaintext content,
//! so a relay that fabricates or downgrades a row is what a test can model.

use crate::client::client_envelope_tests::{BANK, Receiver, VICTIM, hand_push, held_key};
use crate::client::client_tests::{TOKEN, cfg, create_item, serve, sqlite};
use crate::client::{pull, pull_with_denial, push};
use crate::client_refusal::{PLAINTEXT_REFUSED_KEYLESS_REASON, PLAINTEXT_REFUSED_REASON};
use crate::credential_fixtures::{Scratch, record_as};
use crate::crypto::SyncCipherKey;
use crate::denial::{DenialCarrier, denial_mutation};
use crate::denial_fixtures::FakeDenial;
use crate::protocol::{
    ENTITY_KIND_ITEM, OP_DISCARD, OP_INVALIDATE, REASON_MALFORMED, SyncContent, SyncMutation,
};
use crate::server::{SyncServer, SyncServerOptions, sync_serve_with_denial};
use clio_store::{
    DeadLetterStatus, DekProvider, DenialVerdict, ErasureDenial, LocalDevKms, SqliteStore, Store,
    SyncStore,
};
use clio_types::Actor;
use serde_json::json;
use std::sync::Arc;

/// A transaction time after every fixture row, so an invalidate closes an axis
/// that is genuinely open.
const PLAIN_STAMP: &str = "2026-01-02T00:00:00Z";

/// The bank a forged carrier claims to cover. It is served by the relay, so the
/// carrier is accepted, and it is never the bank the client pulls, so the
/// relay's own denial marker cannot hide the row being refused.
const COVERED_BANK: &str = "bank-covered";

/// A receiving node and the relay journal it pulls from. The journal handle is
/// what lets a test plant a row the push route would never accept.
pub(crate) fn node(banks: &[&str], cipher: Vec<SyncCipherKey>) -> (Receiver, Arc<SqliteStore>) {
    let (server, relay, _kms) = serve(banks);
    let addr = server.addr().to_owned();
    let store = sqlite();
    let cfg = cfg("dev-a", &store, &addr, cipher);
    (
        Receiver {
            server,
            addr,
            store,
            cfg,
        },
        relay,
    )
}

/// Plant `m` in the relay's journal as the plaintext row a hostile relay would
/// serve: the same row builder and append the server's own apply path uses,
/// with no KMS, so the row stores no sealed content and a puller receives it as
/// plaintext.
fn plant_plain(relay: &Arc<SqliteStore>, m: &SyncMutation) {
    let engine = crate::apply::apply_freshness::test_engine(
        relay.as_ref(),
        relay.as_ref(),
        "srv-1",
        None,
        &m.transaction_time,
    );
    let row = crate::journal_row::journal_row(&engine, m, m).expect("journal row");
    assert!(
        relay
            .journal_append(&row)
            .expect("plant the relay row")
            .inserted,
        "the relay journal took exactly the planted row"
    );
}

/// A relay that carries the deny role, so it accepts a denial operation on push
/// and journals it. A relay with no authority refuses that row outright, which
/// would leave the pull path with nothing to refuse.
fn denial_relay(banks: &[&str]) -> (SyncServer, Arc<FakeDenial>) {
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = Arc::new(SqliteStore::open_in_memory(Arc::clone(&kms)).expect("sqlite open"));
    // The relay must accept the carrier so the pulling client is what refuses
    // the plaintext row, so its credential carries erasure privilege.
    let credentials = Scratch::new("plain-policy-relay");
    credentials.write(&[record_as("scoped-client", TOKEN, Actor::Harness, banks)]);
    let denial = FakeDenial::new("fp-relay-policy");
    let mut server = sync_serve_with_denial(
        SyncServerOptions {
            bind: "127.0.0.1:0".into(),
            store: Arc::clone(&store) as Arc<dyn Store>,
            sync: Arc::clone(&store) as Arc<dyn SyncStore>,
            kms: Arc::clone(&kms),
            banks: banks.iter().map(|bank| (*bank).to_owned()).collect(),
            token_file: Some(credentials.path().to_path_buf()),
            dev_mode: false,
            allow_public_bind: false,
            ttl_secs: None,
            deadline_secs: None,
            max_envelope_skew_secs: None,
            device_id: "srv-1".into(),
            sync_key: None,
            tls: None,
        },
        Arc::clone(&denial) as Arc<dyn ErasureDenial>,
    )
    .expect("serve");
    server.keep_token_store(credentials);
    (server, denial)
}

/// One plaintext mutation a relay could fabricate for `id`: no seal, no
/// authenticated envelope, and empty content, which is exactly the shape a
/// keyless writer's journal row ships as.
fn plain(bank: &str, id: &str, op: &str) -> SyncMutation {
    SyncMutation {
        sync_mutation_id: format!("plain-relay-{op}-{id}"),
        bank: bank.to_owned(),
        entity_kind: ENTITY_KIND_ITEM.into(),
        entity_id: id.to_owned(),
        op: op.to_owned(),
        transaction_time: PLAIN_STAMP.into(),
        device_id: "plain-relay".into(),
        content: SyncContent::Plain(json!({})),
        content_hash: clio_store::sha256_hex(
            crate::keyed_roles::published_digest_salt(),
            "plain-relay",
        ),
        admission_receipt: None,
    }
}

/// The receiver refused the row on the denial path and recorded nothing: the
/// row is quarantined with `reason`, the persisted pull cursor is frozen, and
/// the journal never grew.
fn refused_plain(r: &Receiver, bank: &str, reason: &str) {
    let open = r
        .store
        .dead_letter_list(bank, DeadLetterStatus::Open, 10)
        .expect("dead letters");
    assert_eq!(open.len(), 1, "exactly one row is quarantined in {bank}");
    assert_eq!(
        open[0].reason_code, REASON_MALFORMED,
        "a plaintext row is refused as malformed"
    );
    assert_eq!(
        open[0].detail, reason,
        "the refusal names why this node cannot trust the row"
    );
    assert_eq!(
        r.cfg.sync.cursor_get(bank, "pull").expect("cursor"),
        None,
        "the persisted pull cursor froze before the refused row"
    );
    assert_eq!(
        r.store.journal_max_seq(bank).expect("max seq"),
        0,
        "a refused row appends no journal row"
    );
    assert!(
        r.store
            .journal_list_since(bank, 0, 200)
            .expect("journal")
            .is_empty(),
        "the journal holds nothing for a refused row"
    );
}

/// A sealed node pulled a plaintext row for the live victim and kept the victim
/// live: the refusal is the sealed-mode one and it left no durable trace.
fn sealed_node_refuses_plain(op: &str) {
    let (r, relay) = node(&[BANK], vec![held_key("plain-policy-key")]);
    create_item(&r.store, BANK, VICTIM, "victim gist");
    plant_plain(&relay, &plain(BANK, VICTIM, op));
    pull(&r.cfg, &[BANK.to_owned()]).expect("pull");
    refused_plain(&r, BANK, PLAINTEXT_REFUSED_REASON);
    let identity = r
        .store
        .get_item_identity(BANK, VICTIM)
        .expect("identity read")
        .expect("the victim is still live");
    assert_eq!(
        identity.item_id, VICTIM,
        "the refused {op} left the victim untouched"
    );
    r.server.stop();
}

#[test]
fn sealed_node_refuses_a_plaintext_discard() {
    sealed_node_refuses_plain(OP_DISCARD);
}

#[test]
fn sealed_node_refuses_a_plaintext_invalidate() {
    sealed_node_refuses_plain(OP_INVALIDATE);
}

/// A fabricated plaintext denial carrier names an arbitrary subject: the sealed
/// node refuses the row before apply, so no durable denial is ever recorded.
#[test]
fn sealed_node_refuses_a_plaintext_denial_carrier() {
    let key: SyncCipherKey = held_key("plain-policy-denial-key");
    let (server, _relay_denial) = denial_relay(&[BANK, COVERED_BANK]);
    let addr = server.addr().to_owned();
    let subject = "arbitrary-subject";
    let carrier = DenialCarrier::new("forged-request", &[COVERED_BANK]);
    hand_push(
        &addr,
        BANK,
        denial_mutation(BANK, subject, &carrier, "plain-relay", PLAIN_STAMP),
    );
    let store = sqlite();
    let cfg = cfg("dev-a", &store, &addr, vec![key]);
    let denial = FakeDenial::new("fp-plain-policy");
    pull_with_denial(&cfg, &[BANK.to_owned()], Some(denial.as_ref())).expect("pull");
    let r = Receiver {
        server,
        addr,
        store,
        cfg,
    };
    refused_plain(&r, BANK, PLAINTEXT_REFUSED_REASON);
    assert_eq!(
        denial.records_for(subject),
        0,
        "no durable denial was recorded for the forged subject"
    );
    assert_eq!(
        denial.banks_for(subject),
        None,
        "no bank scope was recorded for the forged subject"
    );
    assert_eq!(
        denial.verdict(subject, None),
        DenialVerdict::Clear,
        "the authority still answers clear"
    );
    assert_eq!(
        denial.generation(),
        0,
        "the authority recorded no denial at all"
    );
    r.server.stop();
}

/// A keyless node pulled a plaintext discard for the live victim and kept the
/// victim live: with no key it cannot verify the row, so it refuses it too.
#[test]
fn keyless_node_refuses_a_plaintext_discard() {
    let (r, relay) = node(&[BANK], Vec::new());
    create_item(&r.store, BANK, VICTIM, "victim gist");
    plant_plain(&relay, &plain(BANK, VICTIM, OP_DISCARD));
    pull(&r.cfg, &[BANK.to_owned()]).expect("pull");
    refused_plain(&r, BANK, PLAINTEXT_REFUSED_KEYLESS_REASON);
    let identity = r
        .store
        .get_item_identity(BANK, VICTIM)
        .expect("identity read")
        .expect("the refused discard left the victim live");
    assert_eq!(identity.item_id, VICTIM);
    r.server.stop();
}

/// A keyless node pulled a plaintext invalidate and left the valid axis open:
/// the row was refused, never applied.
#[test]
fn keyless_node_refuses_a_plaintext_invalidate() {
    let (r, relay) = node(&[BANK], Vec::new());
    create_item(&r.store, BANK, VICTIM, "victim gist");
    plant_plain(&relay, &plain(BANK, VICTIM, OP_INVALIDATE));
    pull(&r.cfg, &[BANK.to_owned()]).expect("pull");
    refused_plain(&r, BANK, PLAINTEXT_REFUSED_KEYLESS_REASON);
    let got = r
        .store
        .get_memory_item(BANK, VICTIM)
        .expect("get")
        .expect("the unapplied row is still stored");
    assert_eq!(
        got.valid_until, None,
        "the refused invalidate left the valid axis open"
    );
    r.server.stop();
}

/// The keyless refusal is actionable: it names the key this node is missing and
/// the deliberate discard, so the operator can unblock the frozen cursor.
#[test]
fn keyless_refusal_reason_names_the_remedy() {
    let (r, relay) = node(&[BANK], Vec::new());
    plant_plain(&relay, &plain(BANK, VICTIM, OP_DISCARD));
    pull(&r.cfg, &[BANK.to_owned()]).expect("pull");
    let open = r
        .store
        .dead_letter_list(BANK, DeadLetterStatus::Open, 10)
        .expect("dead letters");
    assert_eq!(open.len(), 1, "the keyless node quarantined the row");
    let detail = open[0].detail.clone();
    assert!(
        detail.contains("clio sync keygen"),
        "the refusal names the keygen remedy: {detail}"
    );
    assert!(
        detail.contains("sync_ack_skip"),
        "the refusal names the discard path: {detail}"
    );
    r.server.stop();
}

/// The library entry point itself refuses a keyless export: `127.0.0.1:1` has
/// no listener, so a call that reached the transport would fail differently.
#[test]
fn keyless_push_is_refused_before_any_connection() {
    let a = sqlite();
    create_item(&a, "bk", "i-1", "never leaves in the clear");
    let cfg = cfg("dev-keyless", &a, "127.0.0.1:1", Vec::new());
    let err = push(&cfg, &["bk".to_owned()]).expect_err("a keyless export is refused");
    assert_eq!(err.code, clio_types::ErrorCode::ConfigCorrupt, "{err:?}");
    assert!(err.message.contains("no sync key"), "{err}");
    assert!(err.message.contains("clio sync keygen"), "{err}");
}
