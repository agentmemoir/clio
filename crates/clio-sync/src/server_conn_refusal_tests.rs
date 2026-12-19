// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the refusals the sync server gives a request it has read
//! in full, through the real `sync_serve` entry point.
//!
//! ## Owns
//! - The 400, 401 and 403 answers of the connection handler
//!
//! ## Does not own
//! - The resource bounds (`server_conn_tests`)
//! - Head parsing (`http_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::server::server_tests::{raw_exchange, serve};

/// Each refusal a fully read request can still draw, through the real listener.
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
