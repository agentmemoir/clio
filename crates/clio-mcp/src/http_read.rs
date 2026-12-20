// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading one HTTP/1.1 request off a
//! Streamable HTTP connection under the transport resource bounds: the 64 KiB
//! head cap, the 10 MiB body cap, the total request deadline, and the shorter
//! header-read budget that is a slice of it.
//!
//! ## Owns
//! - Byte-level request reading and header parsing for the HTTP transport,
//!   split into the head and the body so the gates run between them
//! - The one-way head parse: duplicate framing and identity headers, any
//!   `Transfer-Encoding`, folded lines, control bytes, and malformed request
//!   lines, names, or lengths are 400
//! - Deadline-driven read timeouts (408) and oversize refusals (413)
//!
//! ## Does not own
//! - Routing, auth, sessions, and response writing (see `http`)
//! - The bound values themselves (defined and documented in `http`)
//!
//! ## Boundary
//!
//! Changes to how a request is read or bounded should normally require
//! changes here. Changes to routing or tool behavior should not require
//! changes here.

use crate::http::{MAX_BODY, MAX_BODY_VALUES, MAX_HEAD_BYTES};
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Longest single blocking read wait. The bound in force governs the read —
/// the total deadline, the header budget, or one body-progress slice — and a
/// single wait never exceeds the time left before that bound.
const READ_SLICE: Duration = Duration::from_secs(5);

/// Floor for the header budget. A budget of zero would expire before the first
/// read and refuse every client, even one whose whole head is already queued,
/// so no configured value can take the header budget below one second.
const HEAD_FLOOR_SECS: u64 = 1;

/// Refusal message for the head cap, naming the bound and its value.
fn head_cap_message() -> String {
    format!(
        "header block exceeds the {} KiB head cap",
        MAX_HEAD_BYTES / 1024
    )
}

/// Refusal message for the body cap, naming the bound and its value.
fn body_cap_message() -> String {
    format!(
        "request body exceeds the {} MiB body cap",
        MAX_BODY / (1024 * 1024)
    )
}

/// One parsed HTTP request.
pub(crate) struct HttpRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body: String,
}

impl HttpRequest {
    #[must_use]
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.headers.get(key).map(std::string::String::as_str)
    }
}

/// The bytes already read for one request and the body length its head
/// declared, held between [`read_head`] and [`read_body`].
pub(crate) struct PendingBody {
    buf: Vec<u8>,
    body_start: usize,
    content_length: usize,
}

/// Read and parse one request head under the header budget.
///
/// The body is not read here. The caller judges the head first (verb, Origin,
/// Host, and credential) and reads the body with [`read_body`] only for a head
/// it admits, so a peer with no credential never makes the server buffer a body.
/// The returned request has an empty body. `Ok(None)` is a clean EOF before a
/// request (no response).
///
/// # Errors
/// Deadline expiry (408), an oversize head or declared body (413), a head this
/// parser refuses to read one way only (400), or an I/O failure (400).
pub(crate) fn read_head(
    stream: &mut TcpStream,
    head_bound: &ReadBound,
) -> Result<Option<(HttpRequest, PendingBody)>, (u16, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        let n = read_bounded(stream, head_bound, &mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        // The chunk is appended before the head is judged, because the
        // terminator can sit inside the very read that crosses the cap: a head
        // that ends at or before the cap must be served, and only a head with no
        // terminator by then is refused. The buffer therefore overshoots the cap
        // by at most one read, which is bounded, and a client still cannot grow
        // an unterminated header block past it. The head is capped separately
        // from the body because a client controls the header block and the body
        // independently, and could otherwise grow an unbounded header block one
        // small chunk at a time without ever declaring a large body.
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            header_end = pos;
            break;
        }
        // No terminator anywhere inside the cap: the next read would carry the
        // header block past the bound, so refuse before accepting it.
        if buf.len() >= MAX_HEAD_BYTES {
            return Err((413, head_cap_message()));
        }
    }
    // A head whose content ends past the cap is refused, terminator or not.
    if header_end > MAX_HEAD_BYTES {
        return Err((413, head_cap_message()));
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    // A bare CR or LF ends a line for some readers and not for others.
    if head
        .split("\r\n")
        .any(|line| line.bytes().any(|b| b.is_ascii_control() && b != b'\t'))
    {
        return Err((400, "control byte in the request head".into()));
    }
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let parts: Vec<&str> = request_line.split(' ').collect();
    let [method, path, version] = parts[..] else {
        return Err((400, String::new()));
    };
    if method.is_empty() || path.is_empty() || !version.starts_with("HTTP/") {
        return Err((400, String::new()));
    }
    let method = method.to_uppercase();
    let path = path.to_owned();
    let headers = parse_headers(lines)?;
    let content_length = declared_length(&headers)?;
    // The declared body is refused as soon as the head is complete, before a
    // single body byte is read.
    if buf.len() > MAX_BODY || content_length > MAX_BODY {
        return Err((413, body_cap_message()));
    }
    let request = HttpRequest {
        method,
        path,
        headers,
        body: String::new(),
    };
    let pending = PendingBody {
        buf,
        body_start: header_end + 4,
        content_length,
    };
    Ok(Some((request, pending)))
}

/// Read the body an admitted head declared into `request`.
///
/// Each body read is charged to the earlier of the total deadline and a fresh
/// header-budget slice, so a body that makes no progress fails inside the
/// header budget while a body that keeps making progress keeps the total
/// deadline as its hard cap.
///
/// # Errors
/// Deadline expiry (408), a body past the cap (413), or an I/O failure (400).
pub(crate) fn read_body(
    stream: &mut TcpStream,
    request: &mut HttpRequest,
    pending: PendingBody,
    total: &ReadBound,
    head_bound: &ReadBound,
) -> Result<(), (u16, String)> {
    let PendingBody {
        mut buf,
        body_start,
        content_length,
    } = pending;
    let mut chunk = [0u8; 8192];
    while buf.len() < body_start + content_length {
        // Recompute per read, not once for the body: a body that keeps moving
        // restarts its slice, and the total deadline stays the hard ceiling.
        let progress = head_bound.body_progress(total, Instant::now());
        let n = read_bounded(stream, &progress, &mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_BODY {
            return Err((413, body_cap_message()));
        }
    }
    let end = (body_start + content_length).min(buf.len());
    // Judged on the bytes, before the text copy and the parse, so a body of
    // many small values is refused before it can build a large tree.
    if json_value_bound(&buf[body_start..end]) > MAX_BODY_VALUES {
        return Err((
            413,
            format!("request body holds more than {MAX_BODY_VALUES} JSON values"),
        ));
    }
    request.body = String::from_utf8_lossy(&buf[body_start..end]).into_owned();
    Ok(())
}

/// An upper bound on the JSON values a body parses into, in one pass.
///
/// After the first value, every value follows a `[`, a `,` or a `:` outside a
/// string, so one plus the count of those bytes is never below the number of
/// values. Bytes inside a string, escaped quotes included, are not counted.
fn json_value_bound(body: &[u8]) -> usize {
    let mut count = 1;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in body {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'[' | b',' | b':' => count += 1,
                _ => {}
            }
        }
    }
    count
}

/// Header names that must appear at most once. Each one decides how the
/// request is framed or who sent it, so two copies would let two readers of
/// the same bytes see two different requests.
const SINGLE_HEADERS: [&str; 6] = [
    "authorization",
    "content-length",
    "content-type",
    "host",
    "origin",
    "transfer-encoding",
];

/// Parse the header lines of one head, refusing every spelling that two HTTP
/// readers could disagree about.
///
/// A folded continuation line (obs-fold), a line with no colon, a name with
/// whitespace or other non-token bytes, and a second copy of a framing or
/// identity header are all a 400, because reading any of them one way here
/// and another way in a proxy is how a request is smuggled.
fn parse_headers<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> Result<HashMap<String, String>, (u16, String)> {
    let mut headers = HashMap::new();
    for line in lines {
        if line.starts_with([' ', '\t']) {
            return Err((400, "folded header lines are not accepted".into()));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err((400, "header line without a colon".into()));
        };
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err((400, "malformed header name".into()));
        }
        let name = name.to_ascii_lowercase();
        if headers.contains_key(&name) && SINGLE_HEADERS.contains(&name.as_str()) {
            return Err((400, format!("duplicate {name} header")));
        }
        headers.insert(name, value.trim().to_owned());
    }
    Ok(headers)
}

/// The body length a head declares, refusing any framing but one plain
/// `Content-Length`.
///
/// `Transfer-Encoding` is refused outright: this server reads only a declared
/// length, and a proxy that honours the encoding would frame the same bytes
/// differently. An unparsable length is refused rather than read as zero.
fn declared_length(headers: &HashMap<String, String>) -> Result<usize, (u16, String)> {
    if headers.contains_key("transfer-encoding") {
        return Err((400, "transfer-encoding is not accepted".into()));
    }
    let Some(raw) = headers.get("content-length") else {
        return Ok(0);
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err((400, "malformed content-length".into()));
    }
    // A digit string too long for usize is far past the body cap.
    Ok(raw.parse().unwrap_or(usize::MAX))
}

/// Whether a byte may appear in a header name (an RFC 9110 token).
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// One instant a read is bounded by, and the words that name it in a 408.
pub(crate) struct ReadBound {
    deadline: Instant,
    secs: u64,
    name: &'static str,
}

impl ReadBound {
    /// The total request deadline, charged to the whole read.
    pub(crate) fn total(now: Instant, secs: u64) -> Self {
        Self {
            deadline: now + Duration::from_secs(secs),
            secs,
            name: "total request deadline",
        }
    }

    /// The header budget, floored at `HEAD_FLOOR_SECS` and clamped to the total
    /// deadline it is a slice of. When it is not shorter than the total, the
    /// total is the bound and keeps its own words, so a single configured
    /// deadline still reports itself.
    pub(crate) fn head(now: Instant, total_secs: u64, secs: u64) -> Self {
        let secs = secs.max(HEAD_FLOOR_SECS);
        if secs >= total_secs {
            return Self::total(now, total_secs);
        }
        Self {
            deadline: now + Duration::from_secs(secs),
            secs,
            name: "header read deadline",
        }
    }

    fn expired(&self) -> (u16, String) {
        (
            408,
            format!("request exceeded the {} s {}", self.secs, self.name),
        )
    }

    /// The body-progress budget for one read, as the earlier of the total
    /// deadline and now plus the header budget. Its message names the body
    /// wait, so a starved body is never reported in the header's words.
    fn body_progress(&self, total: &Self, now: Instant) -> Self {
        let progress = now + Duration::from_secs(self.secs);
        if progress < total.deadline {
            Self {
                deadline: progress,
                secs: self.secs,
                name: "body read deadline",
            }
        } else {
            Self {
                deadline: total.deadline,
                secs: total.secs,
                name: "total request deadline",
            }
        }
    }
}

/// One deadline-bounded read of at most `chunk.len()` bytes.
///
/// Returns the byte count; `0` is a clean EOF. The wait never exceeds the
/// time left before the bound; expiry is a 408 naming that bound and its
/// value. A read that times out while bound time remains is retried: the
/// bound is the only cut point, so a scheduler stall cannot manufacture a
/// spurious 400 for a client that is still inside its budget.
fn read_bounded(
    stream: &mut TcpStream,
    bound: &ReadBound,
    chunk: &mut [u8],
) -> Result<usize, (u16, String)> {
    loop {
        let remaining = bound.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(bound.expired());
        }
        // Socket setup results are propagated into the read error path: a
        // socket that cannot take a timeout cannot be bounded.
        stream
            .set_read_timeout(Some(remaining.min(READ_SLICE)))
            .map_err(|_| (400, String::new()))?;
        match stream.read(chunk) {
            Ok(n) => return Ok(n),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Err((400, String::new())),
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[cfg(test)]
#[path = "http_read_framing_tests.rs"]
mod http_read_framing_tests;

#[cfg(test)]
#[path = "http_read_tests.rs"]
mod http_read_tests;
