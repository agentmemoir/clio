// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests `get_json_public`: a host that resolves to a non-public
//! address is refused before any connection, and the plain `get_json` still
//! reaches the same address.
//!
//! ## Owns
//! - The refusal, its error code, and the absence of a connection
//!
//! ## Does not own
//! - Address classification (see `clio_types::net` tests)
//!
//! ## Boundary
//!
//! Changes to the public-only resolver should normally update tests here.

use crate::http::{get_json, get_json_public};
use clio_types::ErrorCode;
use std::net::TcpListener;
use std::time::Duration;

const FAST: Duration = Duration::from_millis(2000);

/// Regression for #975: a name that resolves to loopback reached the listener,
/// because nothing judged the address after resolution.
#[test]
fn a_name_that_resolves_to_loopback_is_refused_before_any_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    for url in [
        format!("http://localhost:{port}/v1/memories/"),
        format!("http://127.0.0.1:{port}/v1/memories/"),
    ] {
        let err = get_json_public(&url, FAST, None).expect_err("a loopback address is refused");
        assert_eq!(err.code, ErrorCode::Forbidden, "{}", err.message);
        assert!(
            err.message.contains("non-public address"),
            "the refusal names the rule: {}",
            err.message
        );
        assert!(
            listener.accept().is_err(),
            "no connection reaches the listener for {url}"
        );
    }
}

#[test]
fn the_plain_fetch_still_connects_to_the_same_address() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let accept = std::thread::spawn(move || listener.accept().is_ok());
    // The listener never answers, so the fetch fails; it must fail after a
    // connection, not before one.
    let _ = get_json(&format!("http://127.0.0.1:{port}/"), FAST, None);
    assert!(accept.join().expect("join"), "the plain fetch connects");
}
