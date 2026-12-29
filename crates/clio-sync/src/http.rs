// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for minimal HTTP/1.1 wire framing shared by the
//! sync transport: request-line parsing, header lookup, and content-length
//! handling for the tiny JSON payloads the protocol uses, plus the per-request
//! resource bounds applied while reading: a 64 KiB head cap (`HEAD_CAP_BYTES`),
//! a 16 MiB body cap (`BODY_CAP_BYTES`), a 5 s per-read slice (`READ_SLICE`),
//! and the total request deadline the caller supplies.
//!
//! ## Owns
//! - Request framing helpers (`read_head`, `read_body`, route parse, header
//!   lookup) and the JSON POST exchange (`post_json` / `post_json_status`)
//! - The per-request read bounds: head cap, body cap, per-read slice, and
//!   in-loop deadline enforcement (values named in the constants below)
//!
//! ## Does not own
//! - Route semantics, auth, or apply behavior (`server`)
//! - Connection lifecycle: pool slots, refusal status mapping, accept loop
//!   (`server_conn`)
//! - Cursor or envelope formats (`protocol`)
//!
//! ## Boundary
//!
//! Changes to HTTP framing or to how the read bounds are enforced in the read
//! loop should normally require changes here. Changes to which status a bound
//! refusal maps to should not require changes here (`server_conn` owns that).
//!
//! Keep this module focused on HTTP wire framing and its read bounds.

use crate::tls::Conn;
use clio_types::{AmError, ErrorCode};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

#[path = "http_client.rs"]
mod http_client;
pub(crate) use http_client::{accepted_answer, post_json, post_json_status};

/// Largest request header block the transport will buffer: a client controls
/// the header block independently of the declared body, so without this cap a
/// client could stream an unbounded header block one small chunk at a time and
/// never declare a large body. The cap is judged on the *completed* head, so a
/// head whose terminator lands at or before this many bytes is served, and only
/// a head still unterminated at the cap is refused with 413. The buffer can
/// therefore exceed the cap by at most one read.
pub(crate) const HEAD_CAP_BYTES: usize = 64 * 1024;

/// Largest request body the sync transport will accept, checked on the
/// *declared* `Content-Length` before any body byte is read. A request that
/// declares no length is bounded by the head cap plus one read, because the
/// read stops at the terminator. Bounds one request's memory cost on this side.
/// Refused with 413.
pub(crate) const BODY_CAP_BYTES: usize = 16 * 1024 * 1024;

/// Per-read timeout slice. This is per-read only: it is renewed by every byte
/// the client sends, so a slow-dripping client never trips it. The total
/// request deadline passed to `read_head` and `read_body` is the real bound.
pub(crate) const READ_SLICE: Duration = Duration::from_secs(5);

/// Largest response body the client will buffer from a peer. The peer declares
/// nothing this side can trust, so the read itself is capped one byte past this
/// limit: a body that fills the extra byte is refused before it is parsed, and a
/// body at or below the cap still reads to its end.
///
/// This cap must exceed the largest push body the sync server accepts
/// (`BODY_CAP_BYTES`, 16 MiB) plus the JSON envelope, because the server's pull
/// page budget always keeps one row: a stored row that big must still be
/// pullable. Twice the accepted maximum leaves that headroom.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Most JSON values one peer response may hold, judged on the bytes before the
/// parse.
///
/// The response is parsed into a `serde_json::Value` tree, so a body of many
/// small values, such as `[0,0,0,...]`, would grow to many times its size. A
/// pull page holds rows within a value budget of `MAX_PUSH_VALUES` and always
/// keeps one row, and every served row holds at most `MAX_PUSH_VALUES` values,
/// so twice that holds any page plus its envelope.
pub(crate) const MAX_RESPONSE_VALUES: usize =
    2 * crate::server::server_push_decode::MAX_PUSH_VALUES;

/// Why `read_head` or `read_body` did not produce its part of a request. The connection owner maps
/// these to refusals: oversize head/body to 413, deadline to 408, and plain
/// I/O errors to a silent close (as before the bounds existed).
#[derive(Debug)]
pub(crate) enum ReadRequestError {
    /// The header block exceeded `HEAD_CAP_BYTES`: either no terminator
    /// arrived by the cap, or the terminator sits past it.
    OversizeHead,
    /// The declared `Content-Length` exceeded `BODY_CAP_BYTES`.
    OversizeBody,
    /// Two HTTP readers could read the head differently.
    Malformed,
    /// The total request deadline expired before the request was complete.
    Deadline,
    /// Other I/O failure; the connection closes without a response.
    Io(std::io::Error),
}

/// One parsed HTTP request line + headers, held between [`read_head`] and
/// [`read_body`].
pub(crate) struct RequestHead {
    /// Route parsed from the request path (`None` = unknown route).
    pub route: Option<Route>,
    /// `Authorization` header value, when present.
    pub authorization: Option<String>,
    /// Body bytes that arrived in the same reads as the head.
    received: Vec<u8>,
    /// Declared `Content-Length`; `0` when the head declares none.
    declared: usize,
}

/// Routes exposed by the sync server transport.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Route {
    /// `POST /sync/push` — client push batch.
    Push,
    /// `POST /sync/pull` — client pull batch.
    Pull,
    /// `GET /sync/status` — server status surface.
    Status,
}

/// Shared error mappers for the transport, one per failure seam. They take
/// the driver's error by value because `map_err` passes it by value.
mod io_mappers {
    #![allow(clippy::needless_pass_by_value)]

    use super::{AmError, ErrorCode};

    pub(crate) fn read(e: std::io::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("read failed: {e}"))
    }

    pub(super) fn connect(e: std::io::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("connect failed: {e}"))
    }

    pub(super) fn timeout(e: std::io::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("timeout setup failed: {e}"))
    }

    pub(super) fn send(e: std::io::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("send failed: {e}"))
    }

    pub(super) fn recv(e: std::io::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("recv failed: {e}"))
    }

    pub(super) fn bad_response(e: serde_json::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("bad response: {e}"))
    }

    pub(super) fn bad_shape(e: serde_json::Error) -> AmError {
        AmError::new(ErrorCode::Internal, format!("bad response shape: {e}"))
    }
}

use io_mappers::bad_response as io_bad_response;
pub(crate) use io_mappers::read as io_read;
use io_mappers::{connect as io_connect, recv as io_recv};
use io_mappers::{send as io_send, timeout as io_timeout};

/// Read one HTTP request head off the stream under the caller's total request
/// deadline (measured from the first accepted byte toward the response).
///
/// The body is not read here, so the caller can judge the head first and read
/// the body with [`read_body`] only for a request it admits. A peer that closes
/// before its head is complete yields a head with no route.
///
/// Bounds enforced inside the loop (never only after it): the header block is
/// refused at `HEAD_CAP_BYTES`, judged on the completed head rather than before
/// the buffer is extended, so a head that ends inside the cap is served; the
/// declared `Content-Length` is refused at `BODY_CAP_BYTES` before any further
/// body byte is read.
///
/// # Errors
/// [`ReadRequestError`] for every bound and I/O failure.
pub(crate) fn read_head(
    stream: &mut Conn,
    deadline: Instant,
) -> Result<RequestHead, ReadRequestError> {
    let mut buf = Vec::new();
    // The chunk is appended before the head is judged, because the terminator
    // can sit inside the very read that crosses the cap: a head that ends at or
    // before the cap must be served, and only a head with no terminator by then
    // is refused. The buffer therefore overshoots the cap by at most one read,
    // which is bounded, and a client still cannot grow an unterminated header
    // block past it.
    while read_some(stream, deadline, &mut buf)? > 0 {
        let Some(pos) = find_head_end(&buf) else {
            // No terminator anywhere inside the cap: the next read would carry
            // the header block past the bound, so refuse before accepting it.
            if buf.len() >= HEAD_CAP_BYTES {
                return Err(ReadRequestError::OversizeHead);
            }
            continue;
        };
        if pos > HEAD_CAP_BYTES {
            return Err(ReadRequestError::OversizeHead);
        }
        let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
        if !is_one_way_head(&head) {
            return Err(ReadRequestError::Malformed);
        }
        let declared = content_length(&head).unwrap_or(0);
        if declared > BODY_CAP_BYTES {
            return Err(ReadRequestError::OversizeBody);
        }
        return Ok(RequestHead {
            route: parse_route(&head),
            authorization: header_value(&head, "authorization"),
            received: buf.split_off(pos + 4),
            declared,
        });
    }
    Ok(RequestHead {
        route: None,
        authorization: None,
        received: Vec::new(),
        declared: 0,
    })
}

/// Read the body an admitted head declared, under the same total deadline.
///
/// The declared length was held to `BODY_CAP_BYTES` with the head. With no
/// declared length nothing more is read, which leaves at most one read of
/// undeclared body.
///
/// # Errors
/// [`ReadRequestError::Deadline`] and [`ReadRequestError::Io`].
pub(crate) fn read_body(
    stream: &mut Conn,
    head: RequestHead,
    deadline: Instant,
) -> Result<String, ReadRequestError> {
    let mut body = head.received;
    while body.len() < head.declared && read_some(stream, deadline, &mut body)? > 0 {}
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Append one read to `buf` and return its length; `0` is the end of the
/// stream. Each wait is at most the remaining deadline capped by `READ_SLICE`,
/// and a deadline that expires mid-read is [`ReadRequestError::Deadline`].
fn read_some(
    stream: &mut Conn,
    deadline: Instant,
    buf: &mut Vec<u8>,
) -> Result<usize, ReadRequestError> {
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ReadRequestError::Deadline);
        }
        // Per-read slice, renewed by every byte; the deadline above is the
        // real bound. Setup failures are propagated, never discarded.
        stream
            .set_read_timeout(Some(remaining.min(READ_SLICE)))
            .map_err(ReadRequestError::Io)?;
        match stream.read(&mut chunk) {
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                return Ok(n);
            }
            // The slice expired without a byte; the loop re-checks the
            // remaining deadline and reports `Deadline` when it is spent.
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(ReadRequestError::Io(e)),
        }
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Whether every HTTP reader reads `head` the same way, so a proxy in front of
/// this server cannot frame or authorize a request differently: CRLF line ends
/// only, a three-part request line, named header lines, no
/// `Transfer-Encoding`, and at most one `Authorization` and one numeric
/// `Content-Length`.
fn is_one_way_head(head: &str) -> bool {
    let mut lines = head.split("\r\n");
    if head
        .split("\r\n")
        .any(|line| line.bytes().any(|b| b.is_ascii_control() && b != b'\t'))
        || lines.next().is_none_or(|line| line.split(' ').count() != 3)
    {
        return false;
    }
    let (mut lengths, mut credentials) = (0, 0);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        if name.is_empty() || name.contains([' ', '\t']) {
            return false;
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return false;
        }
        if name.eq_ignore_ascii_case("authorization") {
            credentials += 1;
        }
        if name.eq_ignore_ascii_case("content-length") {
            lengths += 1;
            let value = value.trim();
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
        }
    }
    lengths <= 1 && credentials <= 1
}

pub(crate) fn parse_route(head: &str) -> Option<Route> {
    let first_line = head.lines().next()?;
    let path = first_line.split_whitespace().nth(1)?;
    match path {
        "/sync/push" => Some(Route::Push),
        "/sync/pull" => Some(Route::Pull),
        "/sync/status" => Some(Route::Status),
        _ => None,
    }
}

pub(crate) fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines()
        .find(|line| {
            line.split_once(':')
                .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        })
        .and_then(|line| line.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
}

pub(crate) fn content_length(head: &str) -> Option<usize> {
    header_value(head, "content-length")?.parse().ok()
}

/// The client stream: a plain socket or TLS over one.
trait ReadWrite: Read + Write {}

impl<T: Read + Write> ReadWrite for T {}

#[cfg(test)]
#[path = "http_tests.rs"]
mod http_tests;
