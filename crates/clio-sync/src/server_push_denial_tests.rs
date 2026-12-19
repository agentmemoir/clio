// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the denial behavior of the sync push and pull routes: a
//! push credential may not record serve markers for a bank it cannot reach,
//! only an erasure actor's carrier records the covered bank's marker, a carrier
//! from a token whose actor carries no erasure privilege is refused with no
//! durable record, a push refused by an unreadable authority answers with that
//! refusal's own code, and a pulled row for a denied subject is dead-lettered
//! while a clear row in the same page applies.
//!
//! ## Owns
//! - Behavior coverage for the push route's covered-bank authorization, its
//!   erasure-actor gate, and its coded 500 refusal
//! - Behavior coverage for the guarded client pull (`pull_with_denial`): a
//!   denied subject before any write, a clear row still applied
//!
//! ## Does not own
//! - The pull-side bank guard and the proof round trip (`server_denial_tests`)
//! - The engine-level guards (`apply_denial_tests`)
//!
//! ## Boundary
//!
//! These tests break when the routes' denial refusals change; they never
//! change them.
//!
//! Keep this module focused on the routes' denial refusals.

use crate::apply_fixtures::{env, item_value};
use crate::client::client_tests::{TOKEN, paired_cfg, paired_key};
use crate::client::pull_with_denial;
use crate::credential_fixtures::{Scratch, record_as, secret};
use crate::crypto::SyncCipherKey;
use crate::denial::{DenialCarrier, denial_mutation, denied_bank_marker};
use crate::denial_fixtures::FakeDenial;
use crate::protocol::{ENTITY_KIND_ITEM, OP_UPSERT, REASON_UNAUTHORIZED_ACTOR, SyncMutation};
use crate::server::server_tests::{http, mutation, push_body, serve, sqlite};
use crate::server::{SyncServer, SyncServerOptions, sync_serve_with_denial};
use clio_store::{DeadLetterStatus, ErasureDenial, SqliteStore, Store, SyncStore};
use clio_types::Actor;
use serde_json::{Value, json};
use std::sync::Arc;

/// A running server with the authority wired and three credentials: an
/// erasure actor's token scoped to `b-a` alone, an erasure actor's token
/// covering both banks, and a bank-scoped token whose actor carries no
/// erasure privilege.
struct Scoped {
    server: SyncServer,
    store: Arc<SqliteStore>,
    denial: Arc<FakeDenial>,
    _scratch: Scratch,
    narrow: String,
    wide: String,
    agent: String,
}

/// Build the three-credential server.
fn serve_scoped() -> Scoped {
    let scratch = Scratch::new("push-carrier-scope");
    let narrow = secret("n");
    let wide = secret("w");
    let agent = secret("a");
    scratch.write(&[
        record_as("client-narrow", &narrow, Actor::Harness, &["b-a"]),
        record_as("client-wide", &wide, Actor::Harness, &["b-a", "b-b"]),
        record_as("client-agent", &agent, Actor::Agent, &["b-a"]),
    ]);
    let (store, kms) = sqlite();
    let denial = FakeDenial::new("fp-1");
    let server = sync_serve_with_denial(
        SyncServerOptions {
            bind: "127.0.0.1:0".into(),
            store: Arc::clone(&store) as Arc<dyn Store>,
            sync: Arc::clone(&store) as Arc<dyn SyncStore>,
            kms,
            banks: vec!["b-a".into(), "b-b".into()],
            token_file: Some(scratch.path().to_path_buf()),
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
    Scoped {
        server,
        store,
        denial,
        _scratch: scratch,
        narrow,
        wide,
        agent,
    }
}

/// The one denial operation a request sends for `subject`, covering `banks`
/// and riding `bank`.
fn denial_op(bank: &str, subject: &str, request_ref: &str, banks: &[&str]) -> SyncMutation {
    denial_mutation(
        bank,
        subject,
        &DenialCarrier::new(request_ref, banks),
        "dev-a",
        "2026-01-01T00:00:00Z",
    )
}

/// One push of `mutations` under `bank` with `token`.
fn push(addr: &str, token: &str, bank: &str, mutations: &[SyncMutation]) -> (u16, Value) {
    http(
        addr,
        "POST",
        "/sync/push",
        Some(token),
        Some(&push_body(bank, mutations)),
    )
}

/// One pull of `bank` with `token`.
fn pull(addr: &str, token: &str, bank: &str) -> (u16, Value) {
    http(
        addr,
        "POST",
        "/sync/pull",
        Some(token),
        Some(&json!({ "bank": bank, "cursor": "", "limit": 10 })),
    )
}

/// One item mutation sealed under `key` in its own execution envelope, which is
/// the only shape the pulling node accepts.
fn sealed_item(
    mid: &str,
    id: &str,
    subject: &str,
    stamp: &str,
    gist: &str,
    key: &SyncCipherKey,
) -> SyncMutation {
    let content = item_value("b-a", id, subject, stamp, gist);
    let mutation = env(
        mid,
        "b-a",
        ENTITY_KIND_ITEM,
        id,
        OP_UPSERT,
        stamp,
        "dev-a",
        content.clone(),
    );
    crate::envelope_fixtures::seal_content_for(mutation, key, &content)
}

/// A credential for `b-a` alone cannot record the serve marker of `b-b`: the
/// carrier is refused whole before any marker exists, so one bank's token can
/// never durably refuse another bank's reads.
#[test]
fn a_credential_cannot_record_a_marker_for_a_bank_it_cannot_reach() {
    let s = serve_scoped();
    let addr = s.server.addr().to_owned();
    let op = denial_op("b-a", "s-held", "req-1", &["b-a", "b-b"]);
    let (status, ack) = push(&addr, &s.narrow, "b-a", std::slice::from_ref(&op));
    assert_eq!(status, 200, "{ack}");
    assert_eq!(
        ack["rejected"],
        json!(["denial:req-1"]),
        "the carrier is refused: {ack}"
    );
    assert_eq!(ack["accepted"], json!([]));
    assert!(
        ack.get("denial_acks").is_none(),
        "no proof rides a refusal, and the empty list is omitted: {ack}"
    );
    assert_eq!(
        s.denial.records_for(&denied_bank_marker("b-b")),
        0,
        "no marker for the bank the credential cannot reach"
    );
    assert_eq!(
        s.denial.records_for(&denied_bank_marker("b-a")),
        0,
        "a refused carrier records no marker at all"
    );
    assert_eq!(
        s.denial.records_for("s-held"),
        0,
        "no subject denial either"
    );
    assert_eq!(
        s.store
            .dead_letter_count("b-a", DeadLetterStatus::Open)
            .unwrap(),
        1,
        "the refusal is quarantined under the authorized envelope bank"
    );
    let (status, page) = pull(&addr, &s.wide, "b-b");
    assert_eq!(status, 200, "b-b still serves its readers: {page}");
    s.server.stop();
}

/// A carrier from an erasure actor whose every covered bank is authorized
/// records one durable marker per bank and one subject denial.
#[test]
fn an_erasure_actor_carrier_records_every_covered_banks_marker() {
    let s = serve_scoped();
    let addr = s.server.addr().to_owned();
    let op = denial_op("b-a", "s-held", "req-2", &["b-a"]);
    let (status, ack) = push(&addr, &s.narrow, "b-a", std::slice::from_ref(&op));
    assert_eq!(status, 200, "{ack}");
    assert_eq!(ack["accepted"], json!(["denial:req-2"]), "{ack}");
    assert_eq!(
        s.denial.records_for(&denied_bank_marker("b-a")),
        1,
        "the covered bank's marker is durable"
    );
    assert_eq!(
        s.denial.records_for("s-held"),
        1,
        "the subject denial is durable"
    );
    s.server.stop();
}

/// A token whose actor carries no erasure privilege cannot record a denial,
/// even for the one bank it may reach: no subject denial and no bank marker
/// are written, so the token cannot poison its own bank, and that bank keeps
/// serving.
#[test]
fn a_bank_token_without_erasure_privilege_cannot_record_a_denial() {
    let s = serve_scoped();
    let addr = s.server.addr().to_owned();
    let op = denial_op("b-a", "s-held", "req-agent", &["b-a"]);
    let (status, ack) = push(&addr, &s.agent, "b-a", std::slice::from_ref(&op));
    assert_eq!(status, 200, "{ack}");
    assert_eq!(
        ack["rejected"],
        json!(["denial:req-agent"]),
        "the carrier is refused: {ack}"
    );
    assert_eq!(ack["accepted"], json!([]));
    assert!(
        ack.get("denial_acks").is_none(),
        "no proof rides a refusal: {ack}"
    );
    assert_eq!(
        s.denial.records_for("s-held"),
        0,
        "no subject denial is recorded"
    );
    assert_eq!(
        s.denial.records_for(&denied_bank_marker("b-a")),
        0,
        "the token cannot record a marker for its own bank"
    );
    assert!(
        s.store
            .journal_get("b-a", &op.sync_mutation_id)
            .unwrap()
            .is_none(),
        "a refused carrier is never journaled"
    );
    assert_eq!(
        s.store
            .dead_letter_count("b-a", DeadLetterStatus::Open)
            .unwrap(),
        1,
        "the refusal is quarantined for the operator"
    );
    let rows = s
        .store
        .dead_letter_list("b-a", DeadLetterStatus::Open, 10)
        .unwrap();
    assert_eq!(
        rows[0].reason_code, REASON_UNAUTHORIZED_ACTOR,
        "the refusal names the actor gate"
    );
    let (status, page) = pull(&addr, &s.wide, "b-a");
    assert_eq!(status, 200, "the bank still serves: {page}");
    s.server.stop();
}

/// A push the authority refuses mid-batch answers with the refusal's own code
/// and message, so a client can tell a damaged authority (`config_corrupt`)
/// from a transient storage failure; nothing is applied behind the refusal.
/// The row rides as a denial carrier, the one plaintext shape the route
/// accepts, so the authority is consulted and the refusal under test is its
/// own rather than the route's.
#[test]
fn a_push_refused_by_an_unreadable_authority_answers_its_own_code() {
    let s = serve_scoped();
    let addr = s.server.addr().to_owned();
    s.denial.damage();
    let op = denial_op("b-a", "s-held", "req-refused", &["b-a"]);
    let (status, value) = push(&addr, &s.wide, "b-a", std::slice::from_ref(&op));
    assert_eq!(status, 500, "{value}");
    assert_eq!(
        value["code"], "config_corrupt",
        "the authority refusal keeps its code: {value}"
    );
    let message = value["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("denial authority is unavailable"),
        "the authority's own refusal travels, not a generic one: {value}"
    );
    assert!(
        s.store
            .journal_get("b-a", &op.sync_mutation_id)
            .unwrap()
            .is_none(),
        "a refusal writes nothing durably"
    );
    s.server.stop();
}

/// A peer holding a bank token cannot push a plaintext content row into the
/// serving node's memory: content crosses the push route only as client-sealed
/// bytes, so the row is quarantined under the authorized envelope bank and the
/// acknowledgement rejects it.
#[test]
fn a_pushed_plaintext_content_row_is_refused_and_never_applied() {
    let (server, store) = serve(&["b-a"], Some(TOKEN), false, None, None);
    let addr = server.addr().to_owned();
    let fabricated = mutation("m-plain", "b-a", "2026-01-01T00:00:00Z", "fabricated");
    let (status, ack) = push(&addr, TOKEN, "b-a", std::slice::from_ref(&fabricated));
    assert_eq!(status, 200, "{ack}");
    assert_eq!(
        ack["accepted"],
        json!([]),
        "a plaintext row is not accepted: {ack}"
    );
    assert_eq!(
        ack["rejected"],
        json!(["m-plain"]),
        "the refusal is reported, never silent: {ack}"
    );
    assert!(
        store.get_memory_item("b-a", "i-1").unwrap().is_none(),
        "unauthenticated content never reaches this node's memory"
    );
    assert!(
        store.journal_get("b-a", "m-plain").unwrap().is_none(),
        "a refused row is never journaled"
    );
    assert_eq!(
        store
            .dead_letter_count("b-a", DeadLetterStatus::Open)
            .unwrap(),
        1,
        "the refusal is quarantined for the operator"
    );
    server.stop();
}

/// A pulled row for a denied subject is dead-lettered before any write, while
/// a clear row in the same page still applies and the pull cursor does not
/// advance past the refusal.
#[test]
fn a_pulled_denied_subject_is_refused_while_a_clear_row_in_the_batch_applies() {
    let (server, _store) = serve(&["b-a"], Some(TOKEN), false, None, None);
    let addr = server.addr().to_owned();
    let key = paired_key();
    let clear = sealed_item(
        "m-clear",
        "i-clear",
        "s-clear",
        "2026-01-01T00:00:00Z",
        "clear",
        &key,
    );
    let held = sealed_item(
        "m-held",
        "i-held",
        "s-held",
        "2026-01-01T00:00:01Z",
        "held",
        &key,
    );
    let (status, ack) = push(&addr, TOKEN, "b-a", &[clear, held]);
    assert_eq!(status, 200, "{ack}");
    assert_eq!(
        ack["accepted"].as_array().expect("accepted").len(),
        2,
        "the serving peer knows no denial: {ack}"
    );

    let (client_store, _kms) = sqlite();
    let cfg = paired_cfg("dev-a", &client_store, &addr);
    let denial = FakeDenial::new("fp-1");
    denial.deny("s-held", &["b-a"]);
    let rows =
        pull_with_denial(&cfg, &["b-a".to_owned()], Some(denial.as_ref())).expect("pull runs");
    assert_eq!(rows.len(), 1, "one bank reported");

    assert!(
        cfg.store
            .get_memory_item("b-a", "i-clear")
            .unwrap()
            .is_some(),
        "the clear row in the same page applies"
    );
    assert!(
        cfg.store
            .get_memory_item("b-a", "i-held")
            .unwrap()
            .is_none(),
        "the denied row writes no content"
    );
    assert_eq!(
        cfg.sync.dead_letter_status("m-held").unwrap(),
        Some(DeadLetterStatus::Open),
        "the denied row is dead-lettered"
    );
    assert!(
        cfg.sync.journal_get("b-a", "m-held").unwrap().is_none(),
        "a refused row is never journaled"
    );
    assert_eq!(
        cfg.sync.cursor_get("b-a", "pull").unwrap(),
        None,
        "the pull cursor never advances past a refusal"
    );
    server.stop();
}
