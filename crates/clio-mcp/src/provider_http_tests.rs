// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the fetch choice and the retry rule for one provider page.
//!
//! ## Owns
//! - A transient status retried up to three attempts, a refusal not retried
//!
//! ## Does not own
//! - The public-only resolver (`clio-index`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{fetch_with_retry, is_retryable_error};
use clio_types::{AmError, ErrorCode};
use std::io::{Read, Write};

fn state() -> std::sync::Arc<crate::runtime::McpState> {
    crate::runtime::McpState::open_with_effective(
        &crate::runtime::McpOpenOptions::default(),
        &serde_json::json!({ "provider": { "allow_hosts": ["127.0.0.1"] } }),
    )
    .expect("state")
}

#[test]
fn an_operator_host_is_retried_on_a_transient_status() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/", listener.local_addr().expect("addr"));
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = sock.read(&mut [0u8; 4096]);
            let _ = sock
                .write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let err = fetch_with_retry(&state(), &url, None).expect_err("every attempt is busy");
    assert!(err.message.contains("HTTP 503"), "{}", err.message);
    server.join().expect("three attempts reached the server");
}

#[test]
fn a_refusal_is_not_transient() {
    let refused = AmError::new(ErrorCode::Forbidden, "request refused: non-public address");
    assert!(!is_retryable_error(&refused));
}
