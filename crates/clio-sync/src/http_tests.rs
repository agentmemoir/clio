// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the HTTP framing and the JSON POST client against a raw
//! one-shot TCP responder: request-line/header/body parsing, successful decode,
//! and every error path (refused connect, malformed body, wrong shape,
//! non-200 status), plus unit coverage for the read-bound error variants.
//!
//! ## Owns
//! - Unit coverage for `http` (`read_head`, `read_body`, and `post_json`)
//! - The read-bound error variants (`ReadRequestError`) reachable over a socket
//!
//! ## Does not own
//! - Real-server bound enforcement and the payload measurement
//!   (`server_conn_tests`)
//! - Route semantics and apply behavior (`server_tests`)
//! - Client push/pull loops (`client_tests`)
//!
//! ## Boundary
//!
//! Tests here break when HTTP framing or its read-bound error variants
//! change; they never change it.
//!
//! Keep this module focused on HTTP framing and POST-client tests.

use super::io_mappers::bad_shape as io_bad_shape;
use super::{content_length, header_value, parse_route, read_body, read_head};
use crate::http::{BODY_CAP_BYTES, HEAD_CAP_BYTES, ReadRequestError};
use crate::tls::Conn;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

/// A deadline far in the future for tests that do not exercise the deadline.
fn far_deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

/// One-shot TCP responder: accepts one connection, waits for the client to
/// finish sending, then writes `response` verbatim and closes.
#[test]
fn io_error_mappers_produce_internal_errors() {
    let io = || std::io::Error::other("boom");
    for (msg, err) in [
        ("read failed", super::io_read(io())),
        ("connect failed", super::io_connect(io())),
        ("timeout setup failed", super::io_timeout(io())),
        ("send failed", super::io_send(io())),
        ("recv failed", super::io_recv(io())),
    ] {
        assert!(err.message.contains(msg), "unexpected: {}", err.message);
        assert_eq!(err.code, clio_types::ErrorCode::Internal);
    }
    let bad = || serde_json::from_str::<serde_json::Value>("{").expect_err("bad json");
    assert!(
        super::io_bad_response(bad())
            .message
            .contains("bad response")
    );
    assert!(io_bad_shape(bad()).message.contains("bad response shape"));
}

#[test]
fn a_request_is_read_as_route_auth_and_body() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    thread::spawn(move || {
        let mut client = TcpStream::connect(addr).expect("connect");
        client
            .write_all(b"POST /sync/push HTTP/1.1\r\nAuthorization: Bearer t1\r\nContent-Length: 2\r\n\r\n{}")
            .expect("write");
        client.flush().expect("flush");
    });
    let mut stream = Conn::from(listener.accept().expect("accept").0);
    let head = read_head(&mut stream, far_deadline()).expect("read head");
    assert!(matches!(head.route, Some(super::Route::Push)));
    assert_eq!(head.authorization.as_deref(), Some("Bearer t1"));
    let body = read_body(&mut stream, head, far_deadline()).expect("read body");
    assert_eq!(body, "{}");
}

#[test]
fn read_body_assembles_a_body_split_across_reads() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    thread::spawn(move || {
        let mut client = TcpStream::connect(addr).expect("connect");
        client
            .write_all(b"POST /sync/pull HTTP/1.1\r\nContent-Length: 5\r\n\r\n")
            .expect("head");
        client.flush().expect("flush");
        thread::sleep(Duration::from_millis(40));
        client.write_all(b"hello").expect("body");
        client.flush().expect("flush");
    });
    let mut stream = Conn::from(listener.accept().expect("accept").0);
    let head = read_head(&mut stream, far_deadline()).expect("read head");
    assert!(matches!(head.route, Some(super::Route::Pull)));
    let body = read_body(&mut stream, head, far_deadline()).expect("read body");
    assert_eq!(body, "hello");
}

#[test]
fn read_head_refuses_a_header_block_over_the_head_cap() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    thread::spawn(move || {
        let mut client = TcpStream::connect(addr).expect("connect");
        // Over the cap, no terminator: the block alone must be refused.
        let head = format!(
            "POST /sync/push HTTP/1.1\r\nX-Filler: {}\r\n",
            "f".repeat(HEAD_CAP_BYTES + 8192)
        );
        let _ = client.write_all(head.as_bytes());
        let _ = client.flush();
    });
    let mut stream = Conn::from(listener.accept().expect("accept").0);
    assert!(
        matches!(
            read_head(&mut stream, far_deadline()),
            Err(ReadRequestError::OversizeHead)
        ),
        "a header block over the head cap must be refused in the loop"
    );
}

#[test]
fn read_head_refuses_a_declared_body_over_the_body_cap() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    thread::spawn(move || {
        let mut client = TcpStream::connect(addr).expect("connect");
        // Declared over-cap length and no body bytes: refused before reading.
        let head = format!(
            "POST /sync/pull HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            BODY_CAP_BYTES + 1
        );
        let _ = client.write_all(head.as_bytes());
        let _ = client.flush();
        // Keep the socket open briefly: the refusal must not wait for a body.
        thread::sleep(Duration::from_millis(100));
    });
    let mut stream = Conn::from(listener.accept().expect("accept").0);
    assert!(
        matches!(
            read_head(&mut stream, far_deadline()),
            Err(ReadRequestError::OversizeBody)
        ),
        "a declared body over the cap must be refused before body reads"
    );
}

#[test]
fn read_head_refuses_an_already_expired_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    // The client sends nothing and closes: a past deadline must be reported
    // without any read completing a request.
    thread::spawn(move || {
        let client = TcpStream::connect(addr).expect("connect");
        thread::sleep(Duration::from_millis(50));
        drop(client);
    });
    let mut stream = Conn::from(listener.accept().expect("accept").0);
    let expired = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .expect("a past instant");
    assert!(
        matches!(
            read_head(&mut stream, expired),
            Err(ReadRequestError::Deadline)
        ),
        "an expired deadline must surface as the Deadline variant"
    );
}

#[test]
fn framing_helpers_parse_lines_and_headers() {
    assert!(matches!(
        parse_route("GET /sync/status HTTP/1.1"),
        Some(super::Route::Status)
    ));
    assert!(matches!(
        parse_route("POST /sync/pull HTTP/1.1"),
        Some(super::Route::Pull)
    ));
    assert!(parse_route("GET /nope HTTP/1.1").is_none());
    assert!(parse_route("garbage").is_none());
    let head = "POST /sync/push HTTP/1.1\r\nContent-Length: 12\r\nAuthorization: Bearer z\r\n\r\n";
    assert_eq!(content_length(head), Some(12));
    assert_eq!(
        header_value(head, "authorization").as_deref(),
        Some("Bearer z")
    );
    assert_eq!(header_value(head, "missing"), None);
    assert_eq!(content_length("POST /x HTTP/1.1\r\n\r\n"), None);
}

#[test]
fn read_head_refuses_a_head_two_readers_could_read_differently() {
    for lines in [
        "Content-Length: 0\r\nContent-Length: 4\r\n",
        "Content-Length: abc\r\n",
        "Content-Length: +0\r\n",
        "Transfer-Encoding: chunked\r\n",
        "Authorization: Bearer a\r\nAuthorization: Bearer b\r\n",
        "X: y\r\n folded\r\n",
        "X : y\r\n",
        "X: y\nTransfer-Encoding: chunked\r\n",
    ] {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let mut client =
            std::net::TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let mut stream = Conn::from(listener.accept().expect("accept").0);
        std::io::Write::write_all(
            &mut client,
            format!("POST /sync/push HTTP/1.1\r\n{lines}\r\n").as_bytes(),
        )
        .expect("write");
        client
            .shutdown(std::net::Shutdown::Write)
            .expect("half close");
        assert!(
            read_head(&mut stream, far_deadline()).is_err(),
            "must refuse {lines:?}"
        );
    }
}
