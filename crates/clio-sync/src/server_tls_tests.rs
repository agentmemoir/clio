// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests `sync_serve` with TLS: a served route answers an
//! `https://` client, a plain client gets no answer, and unusable TLS files
//! refuse the serve call before it binds.
//!
//! ## Owns
//! - A status route answered over TLS through `sync_serve`, and a refusal that
//!   reaches a client still sending its body
//! - The plain request a TLS server never answers
//! - The start-time refusal of unusable TLS files
//!
//! ## Does not own
//! - The TLS layer's own checks (`tls_tests`)
//! - Plain-HTTP serving (`server_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{SyncServer, SyncServerOptions, sync_serve};
use crate::http::post_json_status;
use crate::server::server_tests::{raw_exchange, sqlite, status_request};
use crate::tls::ServerTls;
use crate::tls::tls_tests::{fixture, localhost_tls};
use clio_types::ErrorCode;

/// A dev-mode loopback server for bank `b`, served with `tls`.
fn serve_tls(tls: ServerTls) -> Result<SyncServer, clio_types::AmError> {
    let (store, kms) = sqlite();
    sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: store.clone(),
        sync: store,
        kms,
        banks: vec!["b".into()],
        token_file: None,
        dev_mode: true,
        allow_public_bind: false,
        ttl_secs: Some(60),
        deadline_secs: Some(5),
        max_envelope_skew_secs: None,
        device_id: "srv-tls".into(),
        sync_key: None,
        tls: Some(tls),
    })
}

#[test]
fn a_tls_server_answers_an_https_client() {
    let server = serve_tls(localhost_tls()).expect("serve over TLS");
    let port = server
        .addr()
        .rsplit_once(':')
        .expect("host:port")
        .1
        .to_owned();
    let ca = fixture("private_ca.pem");
    let (status, body) = post_json_status(
        &format!("https://localhost:{port}"),
        Some(&ca),
        "/sync/status",
        None,
        &serde_json::json!({}),
    )
    .expect("status over TLS");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["device_id"], "srv-tls", "{body}");
    server.stop();
}

#[test]
fn a_tls_client_sending_a_large_body_reads_the_refusal() {
    let server = serve_tls(localhost_tls()).expect("serve over TLS");
    let port = server.addr().rsplit_once(':').expect("host:port").1;
    let (status, body) = post_json_status(
        &format!("https://localhost:{port}"),
        Some(&fixture("private_ca.pem")),
        "/sync/none",
        None,
        &serde_json::json!({ "filler": "f".repeat(1024 * 1024) }),
    )
    .expect("the refusal reaches the client");
    assert_eq!(status, 404, "{body}");
    server.stop();
}

#[test]
fn a_tls_server_never_answers_a_plain_request() {
    let server = serve_tls(localhost_tls()).expect("serve over TLS");
    let (status, text) = raw_exchange(server.addr(), &status_request(server.addr()));
    assert!(
        !text.contains("srv-tls"),
        "no route answered in the clear: {text}"
    );
    assert!(
        !text.contains("HTTP/"),
        "no cleartext response: {status} {text}"
    );
    server.stop();
}

#[test]
fn unusable_tls_files_refuse_the_serve_call() {
    let err = serve_tls(ServerTls {
        cert_file: fixture("absent.pem"),
        key_file: fixture("server.key.pem"),
    })
    .err()
    .expect("an absent certificate file refuses the serve call");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert!(err.message.contains("absent.pem"), "{}", err.message);
}
