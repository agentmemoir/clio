// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module proves that `read_head` reads a request head one way only:
//! every framing or identity spelling two HTTP readers could disagree about is
//! refused with 400 before any gate or body read.
//!
//! ## Owns
//! - The 400 refusals for duplicate framing and identity headers, any
//!   `Transfer-Encoding`, folded lines, malformed names, and an unparsable
//!   `Content-Length`
//!
//! ## Does not own
//! - The deadline outcomes of the read (see `http_read_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{ReadBound, find_header_end, read_head};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// The outcome of `read_head` over one complete head written to a loopback
/// socket pair on an OS-assigned port.
fn read(head: &str) -> Result<Vec<(String, String)>, (u16, String)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind an OS-assigned port");
    let mut client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
    let (mut server, _) = listener.accept().expect("accept");
    server
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("receive timeout");
    client.write_all(head.as_bytes()).expect("write the head");
    let bound = ReadBound::head(Instant::now(), 30, 5);
    let (request, _) = read_head(&mut server, &bound)?.expect("a request");
    let mut headers: Vec<_> = request.headers.into_iter().collect();
    headers.sort();
    Ok(headers)
}

/// A head with `lines` between the request line and the blank line.
fn head(lines: &str) -> String {
    format!("POST /mcp HTTP/1.1\r\nHost: localhost\r\n{lines}\r\n")
}

#[test]
fn a_plain_head_is_read() {
    let headers = read(&head("Content-Length: 0\r\nAccept: */*\r\n")).expect("served");
    assert!(
        headers.contains(&("content-length".into(), "0".into())),
        "{headers:?}"
    );
}

#[test]
fn a_second_copy_of_a_framing_or_identity_header_is_refused() {
    for name in [
        "Content-Length: 0",
        "Authorization: Bearer evil",
        "Origin: http://evil.example.com",
        "Host: evil.example.com",
        "Content-Type: text/plain",
    ] {
        let first = match name.split_once(':').expect("a header").0 {
            "Host" => String::new(),
            other => format!("{other}: 1\r\n"),
        };
        let outcome = read(&head(&format!("{first}{name}\r\n")));
        let Err((status, message)) = outcome else {
            panic!("a duplicate `{name}` must be refused");
        };
        assert_eq!(status, 400, "{name}");
        assert!(message.starts_with("duplicate "), "{name}: {message}");
    }
}

#[test]
fn a_repeated_header_outside_the_set_is_read() {
    read(&head("Accept: a\r\nAccept: b\r\n")).expect("a list header may repeat");
}

#[test]
fn any_transfer_encoding_is_refused() {
    for value in ["chunked", "identity", ""] {
        let outcome = read(&head(&format!("Transfer-Encoding: {value}\r\n")));
        assert_eq!(
            outcome.map_err(|e| e.0),
            Err(400),
            "Transfer-Encoding: {value}"
        );
    }
}

#[test]
fn a_folded_line_is_refused() {
    let outcome = read(&head("Content-Length: 0\r\n Content-Length: 100\r\n"));
    assert_eq!(outcome.map_err(|e| e.0), Err(400));
    let outcome = read(&head("X-A: 1\r\n\tcontinued\r\n"));
    assert_eq!(outcome.map_err(|e| e.0), Err(400));
}

#[test]
fn a_malformed_header_name_or_line_is_refused() {
    for line in [
        "Content-Length : 5",
        "Bad Name: 1",
        ": empty",
        "no colon here",
    ] {
        let outcome = read(&head(&format!("{line}\r\n")));
        assert_eq!(outcome.map_err(|e| e.0), Err(400), "{line}");
    }
}

#[test]
fn an_unparsable_content_length_is_refused_not_read_as_zero() {
    for value in ["abc", "-1", "+5", "5,5", ""] {
        let outcome = read(&head(&format!("Content-Length: {value}\r\n")));
        assert_eq!(
            outcome.map_err(|e| e.0),
            Err(400),
            "Content-Length: {value}"
        );
    }
}

#[test]
fn an_overflowing_content_length_is_past_the_body_cap() {
    let outcome = read(&head("Content-Length: 99999999999999999999999\r\n"));
    assert_eq!(outcome.map_err(|e| e.0), Err(413));
}

#[test]
fn a_control_byte_or_extra_request_line_token_is_refused() {
    for request in [
        head("X: y\nTransfer-Encoding: chunked\r\n"),
        head("X: y\rTransfer-Encoding: chunked\r\n"),
        head("X: y\0z\r\n"),
        "POST /mcp HTTP/1.1\rTransfer-Encoding: chunked\r\nHost: localhost\r\n\r\n".into(),
        "POST /mcp HTTP/1.1 extra\r\nHost: localhost\r\n\r\n".into(),
        "POST /mcp\r\nHost: localhost\r\n\r\n".into(),
    ] {
        let outcome = read(&request);
        assert_eq!(outcome.map_err(|e| e.0), Err(400), "{request:?}");
    }
    read(&head("X: a\tb\r\n")).expect("a tab is allowed in a value");
}

/// Only the new bytes are searched, so a blank line cut by a read is found too.
#[test]
fn the_end_of_the_head_is_found_wherever_a_read_cuts_it() {
    let whole = b"GET / HTTP/1.1\r\nHost: a\r\n\r\nbody";
    let end = whole.len() - b"\r\n\r\nbody".len();
    for size in 1..=whole.len() {
        let mut buf = Vec::new();
        let found = whole.chunks(size).find_map(|chunk| {
            buf.extend_from_slice(chunk);
            find_header_end(&buf, chunk.len())
        });
        assert_eq!(found, Some(end), "reads of {size} bytes");
    }
}
