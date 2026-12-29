// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the stdio MCP transport: newline-delimited
//! JSON-RPC over stdin/stdout with stderr-only logging.
//!
//! ## Owns
//! - Line framing, request loop, and stdout purity (no logs on stdout)
//! - Answering each frame through the handshake or the stateless dispatcher
//! - The per-frame byte cap and the JSON value bound on each input line
//!
//! ## Does not own
//! - The revision's request rules (see `stateless` and `handshake`)
//! - Tool semantics (see `write_tools`/`mutator_tools`)
//!
//! ## Boundary
//!
//! Changes to stdio framing should normally require changes here.
//! Changes to the dispatcher's request rules should not require changes here.
//!
//! Keep this module focused on the stdio transport.

use crate::protocol::{ERR_INVALID_REQUEST, RpcError, error_response};
use crate::runtime::McpState;
use serde_json::Value;
use std::io::{BufRead, Read};

/// A frame line, with its trailing newline, may hold at most this many bytes; a test pins it.
const MAX_FRAME_BYTES: usize = 10 * 1024 * 1024;

/// Run the newline frame loop, asking `answer` for each non-blank frame.
///
/// A frame the answer leaves unanswered writes no line. A frame line longer
/// than `MAX_FRAME_BYTES` ends the session with an `InvalidData` error naming
/// the cap.
fn serve_frames<I, O, F>(mut input: I, output: &mut O, mut answer: F) -> std::io::Result<()>
where
    I: BufRead,
    O: std::io::Write,
    F: FnMut(&str) -> Option<Value>,
{
    let mut line = String::new();
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_FRAME_BYTES as u64 + 1)
            .read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        if read > MAX_FRAME_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "frame exceeds the {} MiB frame cap",
                    MAX_FRAME_BYTES / (1024 * 1024)
                ),
            ));
        }
        let frame = line.trim();
        if frame.is_empty() {
            continue;
        }
        if let Some(response) = answer(frame) {
            // Compact single-line output: no embedded newlines.
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
}

/// Serve MCP over newline-delimited JSON-RPC on `input`/`output`.
///
/// Every response is one compact JSON line; any log output goes to stderr so
/// stdout stays a pure message channel (stdout purity). The stdio transport
/// carries no HTTP headers. A frame that declares its revision is answered by
/// the stateless dispatcher's metadata, revision, capability, and
/// removed-method rules; a client that opens with `initialize` and declares none
/// is answered by the handshake (see `handshake`).
///
/// # Errors
/// Propagates I/O failures from the reader or writer. Also refuses any frame
/// line longer than `MAX_FRAME_BYTES` with an `InvalidData` error naming the
/// cap, which ends the session.
pub fn serve<I, O>(state: &McpState, input: I, output: &mut O) -> std::io::Result<()>
where
    I: BufRead,
    O: std::io::Write,
{
    let mut session = crate::handshake::Session::default();
    serve_frames(input, output, |frame| {
        if clio_types::json_value_bound(frame.as_bytes()) > crate::http::MAX_BODY_VALUES {
            return Some(over_value_bound());
        }
        crate::handshake::admit(&mut session, state, frame)
    })
}

/// The answer to a frame holding more JSON values than an HTTP body may hold.
/// It is judged on the bytes, before any parse builds a value tree.
fn over_value_bound() -> Value {
    let max = crate::http::MAX_BODY_VALUES;
    let err = RpcError::new(
        ERR_INVALID_REQUEST,
        format!("frame holds more than {max} JSON values"),
    );
    error_response(None, &err)
}

#[cfg(test)]
#[path = "stdio_tests.rs"]
mod stdio_tests;

#[cfg(test)]
#[path = "stdio_removed_method_tests.rs"]
mod stdio_removed_method_tests;

#[cfg(test)]
#[path = "stdio_candidate_tests.rs"]
mod stdio_candidate_tests;

#[cfg(test)]
#[path = "stdio_candidate_listing_tests.rs"]
mod stdio_candidate_listing_tests;

#[cfg(test)]
#[path = "stdio_frame_bounds_tests.rs"]
mod stdio_frame_bounds_tests;
