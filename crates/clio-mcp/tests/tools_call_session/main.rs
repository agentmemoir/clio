// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the recorded `tools/call` session guard: one
//! real stdio transcript pins the result envelope, and a stored legacy
//! transcript proves the guard can still tell the status-line envelope apart.
//!
//! ## Owns
//! - The byte-for-byte replay of the recorded session through `stdio::serve`
//! - The decoded payload-copy count that separates one copy from two
//!
//! ## Does not own
//! - Envelope construction (see `protocol`)
//! - Transport framing (see `stdio`)
//!
//! ## Boundary
//!
//! Changes to the fixed `tools/call` result envelope should normally require
//! changes here. Changes to tool dispatch should not require changes here.
//!
//! Keep this module focused on the recorded session guard.

use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_mcp::stdio::serve;
use serde_json::{Value, json};
use std::io::Cursor;

const SESSION: &str = include_str!("../fixtures/tools_call_session.json");
const SESSION_BEFORE: &str = include_str!("../fixtures/tools_call_session_before.json");

const REGENERATE: &str = "regenerate with `cargo build --locked -p clio --bin clio` and `python3 -I \
benchmarks/mcp_token_budget/capture_transcript.py --replay-session --binary target/debug/clio --out \
crates/clio-mcp/tests/fixtures/tools_call_session.json`";

const BASE_COMMIT: &str = "855fd7a6cf0f8f078fab78a0e960e4afb1554e20";

const REGENERATE_BASE: &str = "regenerate the legacy fixture by building `clio` in a checkout of \
`BASE_COMMIT` and running `python3 -I benchmarks/mcp_token_budget/capture_transcript.py \
--replay-session --source-dir <checkout> --binary <checkout>/target/debug/clio --out \
crates/clio-mcp/tests/fixtures/tools_call_session_before.json`; regenerate the current fixture the \
same way from the working tree, without `--source-dir`, to \
`crates/clio-mcp/tests/fixtures/tools_call_session.json`";

/// The metadata block the served revision requires on every request.
fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": clio_mcp::MCP_PROTOCOL_REVISION,
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

/// The two request frames the recorded session holds, rebuilt in code: the
/// revision is discovered rather than negotiated, so the session opens with
/// `server/discover` and then makes its one tool call.
fn request_frames() -> Vec<Value> {
    vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": {"_meta": meta()},
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"_meta": meta(), "name": "ranking_env_get", "arguments": {}},
        }),
    ]
}

/// One compact request line per frame, the way the capture wrote them.
fn session_input(frames: &[Value]) -> String {
    let mut input = String::new();
    for frame in frames {
        input.push_str(&frame.to_string());
        input.push('\n');
    }
    input
}

/// Serve one transport session and return its response lines.
fn responses(input: &str) -> Vec<String> {
    let state = McpState::open_with_effective(
        &McpOpenOptions::default(),
        &json!({ "mcp": { "tool_profile": "all" } }),
    )
    .expect("open the in-memory state");
    let mut out = Vec::new();
    serve(&state, Cursor::new(input.as_bytes().to_vec()), &mut out).expect("serve the session");
    String::from_utf8(out)
        .expect("responses are UTF-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// One recorded exchange field: the request or the response line as stored.
fn recorded(fixture: &str, index: usize, field: &str) -> String {
    let parsed: Value = serde_json::from_str(fixture)
        .unwrap_or_else(|err| panic!("fixture is not JSON ({err}): {REGENERATE}"));
    parsed["exchanges"][index][field]
        .as_str()
        .unwrap_or_else(|| panic!("exchange {index} has no `{field}` string: {REGENERATE}"))
        .to_owned()
}

/// Count the decoded copies of the payload in one `tools/call` response line.
///
/// A present `structuredContent` is one copy. A `content[0].text` that parses
/// back to the same value is a second copy, which the envelope carries for a
/// client that reads only the text block.
fn payload_copies(line: &str) -> (usize, String) {
    let response: Value = serde_json::from_str(line)
        .unwrap_or_else(|err| panic!("response is not JSON ({err}): {REGENERATE}"));
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("response has no result: {REGENERATE}"));
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("response has no content array: {REGENERATE}"));
    assert_eq!(content.len(), 1, "expected one content block: {REGENERATE}");
    let text = content[0]
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("content block has no text: {REGENERATE}"));
    let structured = result.get("structuredContent");
    let mut copies = usize::from(structured.is_some());
    if let Some(structured) = structured
        && serde_json::from_str::<Value>(text).ok().as_ref() == Some(structured)
    {
        copies += 1;
    }
    (copies, text.to_owned())
}

#[test]
fn recorded_session_replays_the_fixed_envelope() {
    let frames = request_frames();
    for (index, frame) in frames.iter().enumerate() {
        let recorded_request: Value = serde_json::from_str(&recorded(SESSION, index, "request"))
            .unwrap_or_else(|err| panic!("recorded request is not JSON ({err}): {REGENERATE}"));
        assert_eq!(
            *frame, recorded_request,
            "rebuilt frame {index} drifted from the recorded session: {REGENERATE}"
        );
    }
    let lines = responses(&session_input(&frames));
    assert_eq!(
        lines.len(),
        frames.len(),
        "session produced {} response lines: {REGENERATE}",
        lines.len()
    );
    assert_eq!(
        lines[0],
        recorded(SESSION, 0, "response"),
        "discovery response drifted from the recorded session: {REGENERATE}"
    );
    assert_eq!(
        lines[1],
        recorded(SESSION, 1, "response"),
        "tools/call response drifted from the recorded session: {REGENERATE}"
    );
    let (copies, _text) = payload_copies(&lines[1]);
    assert_eq!(
        copies, 2,
        "the text block is not the serialized structuredContent: {REGENERATE}"
    );
}

#[test]
fn legacy_session_holds_one_payload_copy() {
    let (copies, text) = payload_copies(&recorded(SESSION_BEFORE, 1, "response"));
    assert_eq!(
        (copies, text.as_str()),
        (1, "ok"),
        "the stored legacy response no longer shows the status line, so this guard proves \
         nothing: {REGENERATE_BASE}"
    );
}

#[test]
fn legacy_base_result_differs_only_in_the_text_block() {
    let after: Value = serde_json::from_str(&recorded(SESSION, 1, "response"))
        .unwrap_or_else(|err| panic!("current fixture is not JSON ({err}): {REGENERATE_BASE}"));
    let before: Value = serde_json::from_str(&recorded(SESSION_BEFORE, 1, "response"))
        .unwrap_or_else(|err| panic!("base fixture is not JSON ({err}): {REGENERATE_BASE}"));
    let mut rebuilt = after["result"].clone();
    rebuilt["content"][0]["text"] = json!("ok");
    // The base capture is from an earlier build, so it names that build's version.
    rebuilt["_meta"]["io.modelcontextprotocol/serverInfo"]["version"] =
        before["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["version"].clone();
    // The tool has reported this field since after the base capture.
    let added = rebuilt["structuredContent"]
        .as_object_mut()
        .and_then(|fields| fields.remove("default_retention_half_life_days"));
    assert_eq!(added, Some(json!(30.0)));
    assert_eq!(
        rebuilt, before["result"],
        "the base result differs from the current one outside the text block: {REGENERATE_BASE}"
    );
}

#[test]
fn fixtures_record_the_source_commit_and_binary_digest() {
    let base: Value = serde_json::from_str(SESSION_BEFORE)
        .unwrap_or_else(|err| panic!("base fixture is not JSON ({err}): {REGENERATE_BASE}"));
    let current: Value = serde_json::from_str(SESSION)
        .unwrap_or_else(|err| panic!("current fixture is not JSON ({err}): {REGENERATE_BASE}"));
    assert_eq!(
        base.pointer("/capture/source_commit")
            .and_then(Value::as_str),
        Some(BASE_COMMIT),
        "the base fixture does not name the commit it was captured from: {REGENERATE_BASE}"
    );
    for (name, fixture) in [("base", &base), ("current", &current)] {
        let digest = fixture
            .pointer("/capture/binary_sha256")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("{name} fixture has no binary digest: {REGENERATE_BASE}"));
        assert!(
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{name} fixture binary digest is not 64 hex characters: {REGENERATE_BASE}"
        );
    }
}

#[test]
fn unknown_tool_is_an_invalid_params_error() {
    let frame = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "no_such_tool_here", "arguments": {}},
    });
    let lines = responses(&session_input(&[frame]));
    assert_eq!(lines.len(), 1, "expected one error line: {REGENERATE}");
    let response: Value = serde_json::from_str(&lines[0])
        .unwrap_or_else(|err| panic!("error line is not JSON ({err}): {REGENERATE}"));
    assert_eq!(
        response.pointer("/error/code").and_then(Value::as_i64),
        Some(-32602),
        "an unknown tool must be an invalid-params error: {REGENERATE}"
    );
    assert!(
        response.get("result").is_none(),
        "an unknown tool must not return a result envelope: {REGENERATE}"
    );
}
