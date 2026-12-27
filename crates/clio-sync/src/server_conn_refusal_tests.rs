// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which refusal the sync server gives a request, and when:
//! on its head alone, before the body arrives, or after the whole request.
//!
//! ## Owns
//! - The 400, 401, 403 and 404 answers of the connection handler
//! - The refusal of a wrong credential before the body is read, and its
//!   delivery to a client that is still sending
//! - Which peer addresses the per-address connection cap counts
//!
//! ## Does not own
//! - The resource bounds (`server_conn_tests`) and slot accounting
//!   (`conn_pool_tests`)
//! - Head parsing (`http_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::take_slot;
use crate::conn_pool::{ConnectionPool, MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER, PoolFull};
use crate::http::{BODY_CAP_BYTES, post_json_status};
use crate::server::server_tests::{raw_exchange, serve};
use std::net::IpAddr;

/// Each refusal a complete request can draw, through the real listener.
#[test]
fn a_malformed_head_a_missing_credential_and_a_bad_body_are_refused() {
    let server = serve(&["b1"], Some("t1"), false, None, None).0;
    let addr = server.addr().to_owned();
    let foreign_bank = r#"{"bank":"b2","mutations":[]}"#;
    for (credential, extra, body, expected) in [
        ("", "Content-Length: 0\r\n", "", 400),
        ("", "", "", 401),
        ("Authorization: Bearer t1\r\n", "", foreign_bank, 403),
    ] {
        let request = format!(
            "POST /sync/push HTTP/1.1\r\nHost: {addr}\r\n{credential}{extra}\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (status, text) = raw_exchange(&addr, request.as_bytes());
        assert_eq!(status, expected, "{credential}{extra}{body}: {text}");
    }
    server.stop();
}

/// The declared body never arrives, so an answer other than the 408 of the
/// request deadline proves that the server did not wait for it.
#[test]
fn a_wrong_credential_is_refused_before_the_body_is_read() {
    let server = serve(&["b1"], Some("t1"), false, None, Some(3)).0;
    let addr = server.addr().to_owned();
    for (credential, expected) in [("wrong", 401), ("t1", 408)] {
        let head = format!(
            "POST /sync/push HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {credential}\r\n\
             Content-Length: {BODY_CAP_BYTES}\r\n\r\n"
        );
        let (status, text) = raw_exchange(&addr, head.as_bytes());
        assert_eq!(status, expected, "credential {credential}: {text}");
    }
    server.stop();
}

/// A client sends its whole body before it reads the answer, so a refusal on
/// the head must still let that send finish.
#[test]
fn a_client_sending_a_large_body_reads_the_refusal() {
    let server = serve(&["b1"], Some("t1"), false, None, None).0;
    let body = serde_json::json!({ "filler": "f".repeat(BODY_CAP_BYTES / 2) });
    for (path, token, expected) in [("/sync/push", "wrong", 401), ("/sync/none", "t1", 404)] {
        let (status, answer) = post_json_status(server.addr(), None, path, Some(token), &body)
            .expect("the refusal reaches the client");
        assert_eq!(status, expected, "{path}: {answer}");
    }
    server.stop();
}

/// One address gets its share of the slots and another address is still served.
#[test]
fn one_peer_address_cannot_take_every_connection_slot() {
    let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
    let peer = |text: &str| text.parse::<IpAddr>().expect("an address");
    let mut held = Vec::new();
    let refused = loop {
        match take_slot(&pool, peer("192.0.2.10")) {
            Ok(slot) => held.push(slot),
            Err(full) => break full,
        }
    };
    assert_eq!(refused, PoolFull::Peer(MAX_CONNECTIONS_PER_PEER));
    assert_eq!(
        refused.to_string(),
        "connection limit for this address reached (4)"
    );
    assert!(
        take_slot(&pool, peer("192.0.2.11")).is_ok(),
        "another address is still served"
    );
}

/// Loopback peers may be many clients behind one local proxy, so only the total
/// cap counts them.
#[test]
fn loopback_peers_are_held_only_by_the_total_cap() {
    for loopback in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
        let peer: IpAddr = loopback.parse().expect("an address");
        let held: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| take_slot(&pool, peer).expect("a slot below the total cap"))
            .collect();
        assert_eq!(
            take_slot(&pool, peer).err(),
            Some(PoolFull::Total(MAX_CONNECTIONS))
        );
        drop(held);
    }
}
