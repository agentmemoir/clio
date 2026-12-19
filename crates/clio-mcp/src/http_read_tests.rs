// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module proves `read_request` at its own layer: on a real loopback
//! socket pair, a head read under a short header budget ends in a 408 naming
//! that budget, and a head that arrives inside the budget is served.
//!
//! ## Owns
//! - The header-deadline outcome of `read_request`, driven directly on a
//!   loopback socket pair on an OS-assigned port
//!
//! ## Does not own
//! - The response bytes and the connection slots (see `http` and `conn_pool`)
//! - The bound values themselves (defined and documented in `http`)
//!
//! ## Boundary
//!
//! Changes to how `read_request` charges a head read to its budget should
//! normally require changes here. Changes to routing, response writing, or
//! connection accounting should not require changes here.

use super::{HttpRequest, ReadBound, json_value_bound, read_body, read_head};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// Total deadline used by both tests. Far above the 1 s header budget, so only
/// the header budget can end a head read, and far above the loopback cost, so
/// a loaded host cannot flake the pass.
const TOTAL_SECS: u64 = 30;

/// Header budget under test. Long enough for a complete head on loopback, so
/// the served case is not a race, and short enough that an expiry is quick.
const HEAD_SECS: u64 = 1;

/// Ceiling on the wait for the header budget to expire. An order of magnitude
/// above the budget, so a budget that never fires fails instead of hanging.
const HEAD_EXPIRY_CEILING: Duration = Duration::from_secs(10);

/// Total deadline for the starved-body case. Short so the red proof (a head
/// budget equal to the total, which disables the body-progress bound) fails in
/// seconds instead of waiting the 30 s total, yet far above the loopback cost
/// of the complete head that starts it.
const STARVED_BODY_TOTAL_SECS: u64 = 5;

/// Body-progress budget under test: the same 1 s slice the head uses.
const STARVED_BODY_HEAD_SECS: u64 = 1;

/// A connected loopback socket pair on an OS-assigned port, with a generous
/// receive timeout on the reading side so a stuck read fails the test instead
/// of hanging it.
fn socket_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind an OS-assigned port");
    let addr = listener.local_addr().expect("listener address");
    let client = TcpStream::connect(addr).expect("connect to the listener");
    let (server, _) = listener.accept().expect("accept the client");
    server
        .set_read_timeout(Some(HEAD_EXPIRY_CEILING))
        .expect("receive timeout");
    (client, server)
}

/// The head and then the body, the order the transport reads an admitted
/// request in.
fn read_request(
    stream: &mut TcpStream,
    total: &ReadBound,
    head: &ReadBound,
) -> Result<Option<HttpRequest>, (u16, String)> {
    let Some((mut request, pending)) = read_head(stream, head)? else {
        return Ok(None);
    };
    read_body(stream, &mut request, pending, total, head)?;
    Ok(Some(request))
}

/// The bounds a served request is read under: a 30 s total and the 1 s header
/// slice inside it.
fn bounds(now: Instant) -> (ReadBound, ReadBound) {
    (
        ReadBound::total(now, TOTAL_SECS),
        ReadBound::head(now, TOTAL_SECS, HEAD_SECS),
    )
}

#[test]
fn partial_head_fails_at_the_header_deadline_with_408() {
    let (mut client, mut server) = socket_pair();
    // A head with no terminator, written in one go. The client then stays
    // open and silent, so the header budget is the only thing that can end
    // the read.
    client
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\n")
        .expect("write a partial head");
    let (total, head) = bounds(Instant::now());
    let started = Instant::now();
    let outcome = read_request(&mut server, &total, &head);
    let elapsed = started.elapsed();
    let Err((status, message)) = outcome else {
        panic!("a partial head must not be read as a request");
    };
    assert_eq!(status, 408, "an expired header budget is a request timeout");
    assert!(
        message.contains("1 s header read deadline"),
        "the refusal must name the header budget and its value: {message}"
    );
    assert!(
        elapsed < HEAD_EXPIRY_CEILING,
        "the 1 s header budget must end the read long before the 30 s total: {elapsed:?}"
    );
}

#[test]
fn complete_head_inside_the_header_deadline_is_served() {
    let (mut client, mut server) = socket_pair();
    client
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .expect("write a complete head");
    let (total, head) = bounds(Instant::now());
    let Ok(Some(request)) = read_request(&mut server, &total, &head) else {
        panic!("a head sent inside the header budget must be served");
    };
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", "/mcp"),
        "the served request must be parsed from the head that was in budget"
    );
}

#[test]
fn zero_header_budget_is_floored_and_serves_a_complete_head() {
    let (mut client, mut server) = socket_pair();
    client
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
        .expect("write a complete head");
    let now = Instant::now();
    let total = ReadBound::total(now, TOTAL_SECS);
    // A head already queued must be served under any configured value: the
    // header budget has a one-second floor, so zero cannot refuse the client
    // before the first read.
    let head = ReadBound::head(now, TOTAL_SECS, 0);
    let Ok(Some(request)) = read_request(&mut server, &total, &head) else {
        panic!("a zero header budget must be floored, not refuse every client");
    };
    assert_eq!(
        request.path, "/mcp",
        "the head queued inside the floored budget must be served"
    );
}

#[test]
fn starved_body_fails_at_the_body_progress_deadline_with_408() {
    let (mut client, mut server) = socket_pair();
    // A complete head that declares one body byte. The client then stays open
    // and silent, so only the body-progress bound can end the read. Without
    // that bound the connection would hold its slot for the whole total.
    client
        .write_all(b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\n\r\n")
        .expect("write a complete head");
    let now = Instant::now();
    let total = ReadBound::total(now, STARVED_BODY_TOTAL_SECS);
    let head = ReadBound::head(now, STARVED_BODY_TOTAL_SECS, STARVED_BODY_HEAD_SECS);
    let started = Instant::now();
    let outcome = read_request(&mut server, &total, &head);
    let elapsed = started.elapsed();
    let Err((status, message)) = outcome else {
        panic!("a starved body must not be read as a request");
    };
    assert_eq!(
        status, 408,
        "an expired body-progress budget is a request timeout"
    );
    assert!(
        message.contains("1 s body read deadline"),
        "the refusal must name the body-progress budget and its value: {message}"
    );
    assert!(
        elapsed < HEAD_EXPIRY_CEILING,
        "the 1 s body-progress budget must end the read long before the 5 s total: {elapsed:?}"
    );
}

/// Write one complete POST with `body` and read it back as the transport does.
fn post(body: &str) -> Result<Option<HttpRequest>, (u16, String)> {
    let (mut client, mut server) = socket_pair();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    // The body can be larger than the socket buffer, so it is written from its
    // own thread while this one reads.
    let writer = std::thread::spawn(move || {
        let _ = client.write_all(request.as_bytes());
        client
    });
    let (total, head) = bounds(Instant::now());
    let outcome = read_request(&mut server, &total, &head);
    drop(writer.join());
    outcome
}

/// Regression for #974: a body of many small values was read and handed to the
/// JSON parse, whose value tree is many times the body size.
#[test]
fn a_body_of_more_values_than_the_cap_is_refused_with_413() {
    let values = crate::http::MAX_BODY_VALUES + 1;
    let body = format!("[{}]", vec!["0"; values].join(","));
    let Err((status, message)) = post(&body) else {
        panic!("a body over the value cap must be refused");
    };
    assert_eq!(status, 413, "{message}");
    assert!(
        message.contains("65536 JSON values"),
        "the refusal must name the cap and its value: {message}"
    );
}

#[test]
fn a_body_at_the_value_cap_is_read() {
    let body = format!(
        "[{}]",
        vec!["0"; crate::http::MAX_BODY_VALUES - 1].join(",")
    );
    let request = post(&body)
        .expect("a body at the cap is read")
        .expect("a request");
    assert_eq!(request.body, body);
}

#[test]
fn the_value_bound_never_counts_bytes_inside_a_string() {
    // One string value whose text holds every counted byte and an escaped quote.
    assert_eq!(json_value_bound(br#""[,:\"[,:""#), 1);
    // Four values (the object, `1`, the array, `2`); the comma before the
    // second key adds one more, so the bound is five.
    assert_eq!(json_value_bound(br#"{"a":1,"b":[2]}"#), 5);
    assert!(json_value_bound(b"[1,2,3]") >= 4);
}
