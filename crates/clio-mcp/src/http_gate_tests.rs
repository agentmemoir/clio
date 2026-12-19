// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module proves the head-stage gates on the wire, through the real
//! accept loop: a refused head is answered before its body is read, a
//! rebinding `Host` is refused, and a peer that keeps presenting wrong
//! credentials is locked out with 429.
//!
//! ## Owns
//! - The order of the head read, the gates, and the body read
//! - The 400 and 403 `Host` answers and the 429 lockout answer on the wire
//!
//! ## Does not own
//! - Each gate's policy (see `http_guard_tests`, `http_auth_tests`, and
//!   `http_auth_throttle_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::accepts_json;
use crate::http::HttpConfig;
use crate::http::http_test_support_tests::{Response, parse_response, request, spawn_server};
use crate::http_auth::CredentialStore;
use crate::http_auth_throttle::MAX_FAILURES;
use clio_config::auth_tokens::{AuthTokenRecord, digest_hex};
use clio_types::Actor;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A config whose one credential is `secret-token`.
fn bound() -> HttpConfig {
    HttpConfig {
        credentials: Some(Arc::new(CredentialStore::from_records(vec![
            AuthTokenRecord {
                label: "ci".into(),
                secret_sha256: digest_hex("secret-token"),
                actor: Actor::Agent,
                banks: vec!["demo".into()],
                created_at: "2026-01-01T00:00:00Z".into(),
            },
        ]))),
        ..HttpConfig::default()
    }
}

/// A POST head to `/mcp` with `extra` header lines and an empty body.
fn head(extra: &str) -> String {
    format!("POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n{extra}\r\n")
}

/// A head that declares a 1 MiB body and sends none of it. Before the gates
/// ran on the head, the server waited for that body and answered 408 when the
/// body-progress budget ran out; now the credential gate answers at once.
#[test]
fn a_head_without_a_credential_is_refused_before_its_body_is_read() {
    let (port, _) = spawn_server(HttpConfig {
        head_deadline_secs: Some(5),
        ..bound()
    });
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1048576\r\n\r\n")
        .expect("write the head");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("receive timeout");
    let started = Instant::now();
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let elapsed = started.elapsed();
    let res = parse_response(&buf);
    assert_eq!(res.status, 401, "the credential gate answers the head");
    assert!(
        elapsed < Duration::from_secs(5),
        "the answer must not wait on the withheld body: {elapsed:?}"
    );
}

#[test]
fn a_loopback_listener_refuses_a_foreign_host_and_a_missing_one() {
    let (port, _) = spawn_server(HttpConfig::default());
    let foreign = request(
        port,
        "POST /mcp HTTP/1.1\r\nHost: evil.example.com:8080\r\nContent-Length: 0\r\n\r\n",
    );
    assert_eq!(foreign.status, 403, "a rebinding name is refused");
    let missing = request(port, "POST /mcp HTTP/1.1\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(missing.status, 400, "HTTP/1.1 requires a Host");
    let own = request(
        port,
        &format!("POST /nope HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"),
    );
    assert_eq!(
        own.status, 404,
        "the listener's own address passes the Host gate"
    );
}

/// Sends one request with `Authorization: Bearer <secret>`.
fn with_secret(port: u16, secret: &str) -> Response {
    request(port, &head(&format!("Authorization: Bearer {secret}\r\n")))
}

#[test]
fn repeated_wrong_credentials_lock_the_peer_out_with_429() {
    let (port, _) = spawn_server(bound());
    for n in 0..MAX_FAILURES {
        assert_eq!(with_secret(port, "wrong").status, 401, "attempt {n}");
    }
    let locked = with_secret(port, "secret-token");
    assert_eq!(
        locked.status, 429,
        "the locked-out peer waits, right secret or not"
    );
    let wait: u64 = locked
        .headers
        .get("retry-after")
        .and_then(|v| v.parse().ok())
        .expect("a Retry-After in seconds");
    assert!((1..=60).contains(&wait), "{wait}");
}

#[test]
fn a_valid_credential_resets_the_failure_count() {
    let (port, _) = spawn_server(bound());
    for _ in 0..MAX_FAILURES - 1 {
        assert_eq!(with_secret(port, "wrong").status, 401);
    }
    assert_ne!(with_secret(port, "secret-token").status, 401, "admitted");
    for _ in 0..MAX_FAILURES - 1 {
        assert_eq!(with_secret(port, "wrong").status, 401, "a new count");
    }
}

/// Wildcard and SSE-only accepts pass; other media types fail.
#[test]
fn accepts_json_admits_json_wildcard_and_sse() {
    assert!(accepts_json(""));
    assert!(accepts_json("*/*"));
    assert!(accepts_json("text/event-stream"));
    assert!(!accepts_json("text/html"));
}
