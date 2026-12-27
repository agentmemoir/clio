// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the test-only fake rerank service and HTTP
//! request decoder that the rerank batch tests and the end-to-end retrieval
//! rerank tests both drive.
//!
//! ## Owns
//! - `batch_server`: a multi-connection fake `/rerank` service that answers one
//!   response per accepted connection and returns every captured request
//! - The request decoder helpers (`read_request_body`, `content_length`,
//!   `json_body`, `texts`) those tests assert on
//!
//! ## Does not own
//! - Any test case or assertion (`rerank_seam_tests`, `rerank_batch_tests`,
//!   `hybrid_rerank_tests`)
//! - The single-connection capture server the adapter tests use
//!   (`fixtures_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

/// Generous bound on one fake-server read or accept, so a client that sends
/// fewer requests fails the test instead of hanging it.
const SERVER_TIMEOUT: Duration = Duration::from_secs(10);

/// Consecutive `Interrupted` reads retried before the helper gives up. The
/// helper is generic over `Read`, so no socket timeout stands behind it and
/// the retry loop needs a bound of its own.
const MAX_INTERRUPTED_RETRIES: usize = 64;

/// Longest head excerpt a failure message carries.
const HEAD_EXCERPT: usize = 80;

/// Read one HTTP request off `reader` up to its `Content-Length` boundary.
///
/// Generic over `Read` so a test can drive it with an in-memory reader that
/// injects an interrupted read without a socket. An interrupted read is
/// retried up to [`MAX_INTERRUPTED_RETRIES`] times in a row; every other end
/// of the read is checked against the header terminator.
pub(crate) fn read_request_body(reader: &mut impl Read) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 16_384];
    let mut interrupted = 0_usize;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => {
                require_header_terminator(&buf, std::io::ErrorKind::UnexpectedEof);
                break;
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                interrupted = 0;
            }
            // An interrupted syscall is not a fault: retry it, bounded.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                interrupted += 1;
                assert!(
                    interrupted <= MAX_INTERRUPTED_RETRIES,
                    "fake server read stayed interrupted for {interrupted} retries after {} bytes: {:?}",
                    buf.len(),
                    e.kind()
                );
                continue;
            }
            Err(e) => {
                require_header_terminator(&buf, e.kind());
                break;
            }
        }
        if let Some(len) = content_length(&buf) {
            let head = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .expect("headers");
            if buf.len() >= head + 4 + len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Check a read that ended now against the header terminator.
///
/// A read that ends after the terminator is a normal end. A clean EOF with no
/// bytes reports a connection that closed before sending any bytes. Any other
/// early end reports the byte count, the error kind, and a head excerpt.
fn require_header_terminator(buf: &[u8], kind: std::io::ErrorKind) {
    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
        return;
    }
    let failure = if buf.is_empty() && kind == std::io::ErrorKind::UnexpectedEof {
        format!(
            "fake server read ended after 0 bytes: the connection closed before sending any bytes ({kind:?})"
        )
    } else {
        let head: String =
            String::from_utf8_lossy(&buf[..buf.len().min(HEAD_EXCERPT)]).into_owned();
        format!(
            "fake server read ended after {} bytes before the header block: {kind:?}; head: {head:?}",
            buf.len()
        )
    };
    panic!("{failure}");
}

/// The `Content-Length` of a partially received request, once its header
/// block is complete.
pub(crate) fn content_length(buf: &[u8]) -> Option<usize> {
    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..head_end]).ok()?;
    head.lines()
        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
        .and_then(|l| l.split(':').nth(1))
        .and_then(|v| v.trim().parse().ok())
}

/// Fake rerank service answering `responses` in order, one connection each.
///
/// Captures every raw request and returns them from the join handle, so a test
/// can assert how many requests were sent and what each carried. The accept
/// loop is bounded by `SERVER_TIMEOUT`: the deadline is a safety net, not the
/// synchronization, which is the accepted connection itself.
pub(crate) fn batch_server(
    responses: Vec<String>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake batch server");
    let addr = listener.local_addr().expect("addr");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let handle = std::thread::spawn(move || {
        let deadline = Instant::now() + SERVER_TIMEOUT;
        let mut captured = Vec::with_capacity(responses.len());
        for response in responses {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "fake server waited {SERVER_TIMEOUT:?} for a connection that never came"
                        );
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("accept failed: {e}"),
                }
            };
            // An accepted socket inherits the listener's nonblocking mode on macOS,
            // and a read timeout does nothing on a nonblocking socket.
            stream.set_nonblocking(false).expect("blocking stream");
            stream
                .set_read_timeout(Some(SERVER_TIMEOUT))
                .expect("read timeout");
            captured.push(read_request_body(&mut stream));
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.flush().expect("flush response");
        }
        captured
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

/// The JSON body of a captured request.
pub(crate) fn json_body(request: &str) -> Value {
    let Some(head_end) = request.find("\r\n\r\n") else {
        let head: String = request.chars().take(80).collect();
        panic!(
            "request is {} bytes and has no header terminator; head: {head:?}",
            request.len()
        );
    };
    serde_json::from_str(&request[head_end + 4..]).expect("request body is JSON")
}

/// The `texts` array of a captured rerank request.
pub(crate) fn texts(request: &str) -> Vec<String> {
    json_body(request)["texts"]
        .as_array()
        .expect("texts array")
        .iter()
        .map(|t| t.as_str().expect("text is a string").to_owned())
        .collect()
}

#[cfg(test)]
#[path = "rerank_seam_tests.rs"]
mod rerank_seam_tests;
