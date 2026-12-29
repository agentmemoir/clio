// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the JSON POST exchange the sync client makes
//! to a remote sync server: one request, a response read under the response
//! bounds, the value bound judged on the response bytes before the parse, and
//! the typed decode.
//!
//! ## Owns
//! - `post_json` and `post_json_status`, and the refusal detail a non-200
//!   answer carries
//!
//! ## Does not own
//! - Request framing, route parsing, and the server-side read bounds (`http`)
//! - Connection lifecycle (`server_conn`) and cursor or envelope formats
//!   (`protocol`)
//!
//! ## Boundary
//!
//! Changes to how the client sends a request or decodes a response should
//! normally require changes here. Changes to the server's framing should not.
//!
//! Keep this module focused on the client POST exchange.

use super::io_mappers::bad_shape as io_bad_shape;
use super::{
    MAX_RESPONSE_BYTES, MAX_RESPONSE_VALUES, ReadWrite, io_bad_response, io_connect, io_recv,
    io_send, io_timeout,
};
use crate::tls::split_remote;
use clio_types::{AmError, ErrorCode, json_value_bound};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

/// POST one JSON request to the remote sync server and decode the typed
/// response. Returns `Err` on any non-200 status (never silent refusals).
///
/// # Errors
/// Connect, transport, or decode failures; non-200 remote status.
pub(crate) fn post_json<T: serde::de::DeserializeOwned>(
    remote: &str,
    tls_ca: Option<&Path>,
    path: &str,
    token: Option<&str>,
    body: &serde_json::Value,
) -> Result<T, AmError> {
    let (status, value) = post_json_status(remote, tls_ca, path, token, body)?;
    accepted_answer(status, value)
}

/// Decode a peer's answer, or repeat its refusal when the status is not 200.
///
/// # Errors
/// A non-200 status, or a body of another shape.
pub(crate) fn accepted_answer<T: serde::de::DeserializeOwned>(
    status: u16,
    value: serde_json::Value,
) -> Result<T, AmError> {
    if status != 200 {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!("remote rejected ({status}){}", refusal_detail(&value)),
        ));
    }
    serde_json::from_value(value).map_err(io_bad_shape)
}

/// Longest peer refusal message the client repeats in its own error.
const REFUSAL_MESSAGE_CHARS: usize = 200;

/// The part of a peer's refusal the client repeats: the `code` and `message`
/// of a sync server's `{ok: false, code, message}` answer, the code a short
/// `snake_case` word and the message cut to `REFUSAL_MESSAGE_CHARS`.
///
/// Any other JSON is left out entirely. The remote is whatever host the caller
/// named, so repeating an arbitrary body would hand back what an internal
/// service answered on that port.
fn refusal_detail(value: &serde_json::Value) -> String {
    let code = value.get("code").and_then(serde_json::Value::as_str);
    let message = value.get("message").and_then(serde_json::Value::as_str);
    let sync_shaped = value.get("ok") == Some(&serde_json::Value::Bool(false));
    match (sync_shaped, code, message) {
        (true, Some(code), Some(message))
            if !code.is_empty()
                && code.len() <= 64
                && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
        {
            let message: String = message.chars().take(REFUSAL_MESSAGE_CHARS).collect();
            format!(": {code}: {message}")
        }
        _ => String::new(),
    }
}

/// POST one JSON request and return the peer's status with its parsed JSON
/// body: the shared exchange behind [`post_json`], for a caller that must
/// keep a 4xx refusal, a retryable non-4xx answer, and a transport failure
/// distinguishable instead of collapsing them.
///
/// A remote written `https://host:port` runs the exchange over TLS: the
/// server's certificate must chain to a bundled public root or to a root in
/// `tls_ca`, and name the host. A bare `host:port` remote is plain HTTP.
///
/// # Errors
/// Connect, TLS, transport, or decode failures.
pub(crate) fn post_json_status(
    remote: &str,
    tls_ca: Option<&Path>,
    path: &str,
    token: Option<&str>,
    body: &serde_json::Value,
) -> Result<(u16, serde_json::Value), AmError> {
    // Serializing a `serde_json::Value` cannot fail.
    let payload = serde_json::to_vec(body).expect("serialize request");
    let (addr, tls) = split_remote(remote);
    let sock = TcpStream::connect(addr).map_err(io_connect)?;
    sock.set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(io_timeout)?;
    let mut stream: Box<dyn ReadWrite> = if tls {
        Box::new(crate::tls::connect(addr, sock, tls_ca)?)
    } else {
        Box::new(sock)
    };
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&payload))
        .map_err(io_send)?;
    // The 10 s read timeout above still applies per read. The take stops the
    // body one byte past the cap, so a peer that would stream an unbounded body
    // costs one read past the limit and never a whole body.
    let mut response = Vec::new();
    Read::take(&mut stream, MAX_RESPONSE_BYTES as u64 + 1)
        .read_to_end(&mut response)
        .map_err(io_recv)?;
    if response.len() > MAX_RESPONSE_BYTES {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!(
                "sync peer at {remote} sent a response larger than {MAX_RESPONSE_BYTES} bytes; \
                 the client refuses it"
            ),
        ));
    }
    let text = String::from_utf8_lossy(&response);
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_start = text.find("\r\n\r\n").map_or(text.len(), |p| p + 4);
    if json_value_bound(text[body_start..].as_bytes()) > MAX_RESPONSE_VALUES {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!(
                "sync peer at {remote} sent a response holding more than \
                 {MAX_RESPONSE_VALUES} JSON values; the client refuses it"
            ),
        ));
    }
    let value: serde_json::Value =
        serde_json::from_str(text[body_start..].trim()).map_err(io_bad_response)?;
    Ok((status, value))
}

#[cfg(test)]
#[path = "http_client_tests.rs"]
mod http_client_tests;
