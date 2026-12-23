// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//
//! This module tests the sync server's error and recovery seams: bind failure,
//! malformed push/pull bodies, bad pull cursors, malformed mutations, refusals
//! the store cannot record, and journal rows whose sealed content cannot be
//! decoded.
//!
//! ## Owns
//! - Error-path coverage for `server` (`sync_serve`, `handle_push`,
//!   `handle_pull`, `journal_row_to_mutation`)
//!
//! ## Does not own
//! - Happy-path transport behavior (`server_tests`)
//! - Client loops (`client_tests`)
//!
//! ## Boundary
//!
//! Tests here break when server error handling changes; they never change it.
//!
//! Keep this module focused on server error-path tests.

use super::server_tests::{http, mutation, push_body, raw_exchange, serve, sqlite};
use crate::credential_fixtures::scoped_store;
use crate::crypto::SyncCipher;
use crate::protocol::{SyncContent, encode_cursor};
use crate::server::{SyncServerOptions, sync_serve};
use clio_store::{
    DekProvider, LocalDevKms, PostgresStore, SqliteStore, Store, SyncJournalRow, SyncStore,
};
use clio_types::ErrorCode;
use serde_json::{Value, json};
use std::sync::Arc;

/// POST a raw (possibly invalid-JSON) body and return the status and reply.
fn http_raw(addr: &str, path: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer t1\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, text) = raw_exchange(addr, request.as_bytes());
    let reply = text
        .split_once("\r\n\r\n")
        .and_then(|(_, reply)| serde_json::from_str(reply).ok());
    (status, reply.unwrap_or_default())
}

/// One pull body per sequence that a 32-bit journal column cannot hold, each
/// with a correct checksum.
fn out_of_range_pulls() -> [String; 3] {
    [i64::from(i32::MAX) + 1, i64::MAX, i64::MIN].map(|seq| {
        json!({ "bank": "b1", "cursor": encode_cursor("b1", seq), "limit": 10 }).to_string()
    })
}

fn invalid_argument(message: &str) -> Value {
    let code = ErrorCode::InvalidArgument.as_str();
    json!({ "ok": false, "code": code, "message": message })
}

/// A server on bank `b1` and token `t1` over the test Postgres database.
fn serve_postgres() -> crate::server::SyncServer {
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = Arc::new(PostgresStore::open(&url, Arc::clone(&kms)).expect("postgres"));
    serve_on(store, kms, "b1", "t1")
}

/// A server on `bank` whose credential store binds `token` to it, plus the
/// store and KMS handles the caller inspects.
fn serve_with_kms(
    bank: &str,
    token: &str,
) -> (
    crate::server::SyncServer,
    Arc<SqliteStore>,
    Arc<dyn DekProvider>,
) {
    let (store, kms) = sqlite();
    let server = serve_on(store.clone(), kms.clone(), bank, token);
    (server, store, kms)
}

fn serve_on<S: Store + SyncStore + 'static>(
    store: Arc<S>,
    kms: Arc<dyn DekProvider>,
    bank: &str,
    token: &str,
) -> crate::server::SyncServer {
    let credentials = scoped_store("error-kms", token, &[bank]);
    let mut server = sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: store.clone(),
        sync: store,
        kms,
        banks: vec![bank.to_owned()],
        token_file: Some(credentials.path().to_path_buf()),
        dev_mode: false,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: None,
        tls: None,
    })
    .expect("serve");
    server.keep_token_store(credentials);
    server
}

fn row(id: &str, sealed: Option<String>, encrypted: bool) -> SyncJournalRow {
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: id.into(),
        bank_id: "b1".into(),
        entity_kind: "item".into(),
        entity_id: "i-1".into(),
        op: "upsert".into(),
        transaction_time: "2026-01-01T00:00:00Z".into(),
        device_id: "dev-a".into(),
        content_hash: "h1".into(),
        content_sealed: sealed,
        client_encrypted: encrypted,
        admission_receipt: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        copy_owner: None,
    }
}

#[test]
fn bind_failure_returns_an_error() {
    let (store, kms) = sqlite();
    // A valid store so the bind is reached; the failure must be the bind.
    let credentials = scoped_store("bind-fail", "t1", &["b1"]);
    let err = sync_serve(SyncServerOptions {
        bind: "not-a-bind-address".into(),
        store: store.clone(),
        sync: store,
        kms,
        banks: vec!["b1".into()],
        token_file: Some(credentials.path().to_path_buf()),
        dev_mode: false,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: None,
        tls: None,
    })
    .err()
    .expect("bad bind address");
    assert!(err.message.contains("bind failed"));
}

#[test]
fn a_bad_body_or_cursor_is_answered_with_400() {
    let (server, _store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    let bad_mutation = push_body("b1", &[]).to_string().replace("[]", "[{}]");
    let pull = |cursor: &str| json!({ "bank": "b1", "cursor": cursor, "limit": 10 }).to_string();
    let undecodable = pull("AAAA");
    let foreign = pull(&encode_cursor("b2", 0));
    let [past_int4, max, min] = out_of_range_pulls();
    let (got, want): (Vec<_>, Vec<_>) = [
        ("/sync/push", "not json", "bad push body"),
        ("/sync/push", &bad_mutation, "bad mutation"),
        ("/sync/pull", "not json", "bad pull body"),
        ("/sync/pull", r#"{"bank":"b1"}"#, "bad pull body"),
        ("/sync/pull", &undecodable, "malformed sync cursor"),
        ("/sync/pull", &foreign, "sync cursor checksum mismatch"),
        ("/sync/pull", &past_int4, "malformed sync cursor"),
        ("/sync/pull", &max, "malformed sync cursor"),
        ("/sync/pull", &min, "malformed sync cursor"),
    ]
    .into_iter()
    .map(|(path, body, message)| {
        (
            http_raw(&addr, path, body),
            (400, invalid_argument(message)),
        )
    })
    .unzip();
    assert_eq!(got, want);
    server.stop();
}

#[test]
fn a_cursor_past_the_store_range_is_answered_with_400_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let server = serve_postgres();
    let addr = server.addr().to_owned();
    let got = out_of_range_pulls().map(|body| http_raw(&addr, "/sync/pull", &body));
    let want = (400, invalid_argument("malformed sync cursor"));
    assert_eq!(got, [want.clone(), want.clone(), want]);
    server.stop();
}

/// Postgres refuses a NUL in a text column, so a mutation id that holds one
/// makes the store fail on that row.
#[test]
fn a_push_the_store_cannot_record_is_answered_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let server = serve_postgres();
    let addr = server.addr().to_owned();
    let row = |bank| mutation("m-\0", bank, "2026-01-01T00:00:00Z", "g");
    let mut sealed = row("b1");
    sealed.content = SyncContent::Cipher(SyncCipher {
        alg: "xchacha20poly1305".into(),
        key_id: None,
        nonce_b64: String::new(),
        ciphertext_b64: String::new(),
    });
    // Refused for its bank, refused as plaintext, and sealed so it is applied.
    let (got, want): (Vec<_>, Vec<_>) = [row("b9"), row("b1"), sealed]
        .into_iter()
        .map(|mutation| {
            let body = push_body("b1", &[mutation]);
            let (status, reply) = http(&addr, "POST", "/sync/push", Some("t1"), Some(&body));
            let message = reply["message"].as_str().unwrap_or_default().to_owned();
            (
                (status, message),
                (500, "push could not be recorded".to_owned()),
            )
        })
        .unzip();
    assert_eq!(got, want);
    server.stop();
}

fn pull_status(addr: &str) -> u16 {
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, _) = http(addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    status
}

#[test]
fn corrupt_client_cipher_row_is_a_server_error() {
    let (server, store, _kms) = serve_with_kms("b1", "t1");
    let addr = server.addr().to_owned();
    store
        .journal_append(&row("m-bad-cipher", Some("}{".into()), true))
        .expect("append");
    assert_eq!(pull_status(&addr), 0);
    server.stop();
}

#[test]
fn corrupt_sealed_envelope_is_a_server_error() {
    let (server, store, _kms) = serve_with_kms("b1", "t1");
    let addr = server.addr().to_owned();
    store
        .journal_append(&row("m-bad-seal", Some("not-an-envelope".into()), false))
        .expect("append");
    assert_eq!(pull_status(&addr), 0);
    server.stop();
}

#[test]
fn sealed_content_that_is_not_json_is_a_server_error() {
    let (server, store, kms) = serve_with_kms("b1", "t1");
    let addr = server.addr().to_owned();
    let envelope = kms
        .encrypt("test.field", "row", "subj", b"not json")
        .expect("encrypt");
    store
        .journal_append(&row(
            "m-bad-content",
            Some(serde_json::to_string(&envelope).expect("envelope json")),
            false,
        ))
        .expect("append");
    assert_eq!(pull_status(&addr), 0);
    server.stop();
}
