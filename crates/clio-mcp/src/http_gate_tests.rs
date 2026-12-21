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

use super::{Gate, accepts_json, shared_address};
use crate::http::HttpConfig;
use crate::http::http_test_support_tests::{parse_response, request, spawn_server};
use crate::http_auth::CredentialStore;
use crate::http_auth_throttle::{AuthThrottle, MAX_FAILURES};
use crate::http_read::HttpRequest;
use clio_config::auth_tokens::{AuthTokenRecord, digest_hex};
use clio_types::Actor;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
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

/// An address off this machine, so the lockout applies to it.
const REMOTE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));

/// The status `gate.admit` answers a request bearing `secret` from `peer`,
/// with 200 for an admitted head.
fn admit_status(cfg: &HttpConfig, throttle: &AuthThrottle, peer: IpAddr, secret: &str) -> u16 {
    let gate = Gate {
        cfg,
        loopback: true,
        throttle,
    };
    let req = HttpRequest {
        method: "POST".into(),
        path: "/mcp".into(),
        headers: [
            ("host".to_owned(), "localhost".to_owned()),
            ("authorization".to_owned(), format!("Bearer {secret}")),
        ]
        .into(),
        body: String::new(),
    };
    gate.admit(&req, peer, Instant::now())
        .err()
        .map_or(200, |refusal| refusal.0)
}

#[test]
fn repeated_wrong_credentials_lock_a_remote_peer_out_with_429() {
    let (cfg, throttle) = (bound(), AuthThrottle::default());
    for n in 0..MAX_FAILURES {
        assert_eq!(
            admit_status(&cfg, &throttle, REMOTE, "wrong"),
            401,
            "attempt {n}"
        );
    }
    assert_eq!(
        admit_status(&cfg, &throttle, REMOTE, "secret-token"),
        429,
        "the locked-out peer waits, right secret or not"
    );
}

#[test]
fn a_valid_credential_resets_the_failure_count() {
    let (cfg, throttle) = (bound(), AuthThrottle::default());
    for _ in 0..2 {
        for _ in 0..MAX_FAILURES - 1 {
            assert_eq!(admit_status(&cfg, &throttle, REMOTE, "wrong"), 401);
        }
        assert_eq!(admit_status(&cfg, &throttle, REMOTE, "secret-token"), 200);
    }
}

/// Every client of a reverse proxy or port forward on this machine shares one
/// loopback peer address, so a lockout of it would lock all of them out.
#[test]
fn a_loopback_peer_is_never_locked_out() {
    let (cfg, throttle) = (bound(), AuthThrottle::default());
    for peer in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        let peer: IpAddr = peer.parse().expect("an address");
        for _ in 0..MAX_FAILURES * 2 {
            assert_eq!(admit_status(&cfg, &throttle, peer, "wrong"), 401);
        }
        assert_eq!(admit_status(&cfg, &throttle, peer, "secret-token"), 200);
    }
}

/// Regression for #988: every client behind one proxy or NAT on another host
/// shares its address, so one client that sent wrong tokens locked out all
/// the others. An address the operator names as a trusted proxy is not
/// counted, in either spelling, and an address it does not name still is.
#[test]
fn a_trusted_proxy_peer_is_never_locked_out() {
    let cfg = HttpConfig {
        trusted_proxies: vec![REMOTE],
        ..bound()
    };
    let throttle = AuthThrottle::default();
    for peer in ["192.0.2.10", "::ffff:192.0.2.10"] {
        let peer: IpAddr = peer.parse().expect("an address");
        for _ in 0..MAX_FAILURES * 2 {
            assert_eq!(admit_status(&cfg, &throttle, peer, "wrong"), 401);
        }
        assert_eq!(admit_status(&cfg, &throttle, peer, "secret-token"), 200);
    }
    let other = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));
    for _ in 0..MAX_FAILURES {
        admit_status(&cfg, &throttle, other, "wrong");
    }
    assert_eq!(admit_status(&cfg, &throttle, other, "secret-token"), 429);
}

/// The per-address connection cap and the lockout read one rule: a loopback
/// peer and a named proxy are shared by many clients, in either spelling, and
/// any other address, an unknown one included, is one client.
#[test]
fn loopback_and_trusted_proxies_are_the_shared_addresses() {
    let trusted = [REMOTE];
    for peer in [
        "127.0.0.1",
        "127.0.0.2",
        "::1",
        "::ffff:127.0.0.1",
        "192.0.2.10",
        "::ffff:192.0.2.10",
    ] {
        assert!(
            shared_address(peer.parse().expect("an address"), &trusted),
            "{peer}"
        );
    }
    for peer in ["192.0.2.11", "0.0.0.0", "2001:db8::1"] {
        assert!(
            !shared_address(peer.parse().expect("an address"), &trusted),
            "{peer}"
        );
    }
}

#[test]
fn concurrent_wrong_credentials_get_no_more_than_the_limit() {
    let cfg = bound();
    for _ in 0..200 {
        let throttle = AuthThrottle::default();
        let start = std::sync::Barrier::new(32);
        let guessed = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..32)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        admit_status(&cfg, &throttle, REMOTE, "wrong")
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("worker"))
                .filter(|status| *status == 401)
                .count()
        });
        assert_eq!(guessed, MAX_FAILURES as usize);
    }
}

/// A refusal that leaves body bytes unread must still reach the client: an
/// abortive close would break the client's send and can drop the answer.
#[test]
fn a_refusal_reaches_a_client_that_sent_its_whole_body() {
    let (port, _) = spawn_server(bound());
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let body = vec![b'a'; 4 * 1024 * 1024];
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).expect("write the head");
    stream.write_all(&body).expect("write the body");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("receive timeout");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("no reset");
    assert_eq!(parse_response(&buf).status, 401);
}

/// Wildcard and SSE-only accepts pass; other media types fail.
#[test]
fn accepts_json_admits_json_wildcard_and_sse() {
    assert!(accepts_json(""));
    assert!(accepts_json("*/*"));
    assert!(accepts_json("text/event-stream"));
    assert!(!accepts_json("text/html"));
}
