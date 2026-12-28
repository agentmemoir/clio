// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the stdio transport conformance suite: it
//! drives the write set over stdio and checks stdout purity plus parity against
//! the in-process dispatcher.
//!
//! ## Owns
//! - `run_stdio`, the batch frame driver that asserts each stdout line is one
//!   compact JSON-RPC response.
//! - `stdio_write_set_matrix_with_parity`, the write-set parity test over stdio.
//! - `stdio_removed_handshake_is_unknown_and_notifications_are_silent`, the
//!   removed-method and notification contract over the same transport.
//! - `stdio_initialize_opens_a_session_that_lists_and_calls_tools`, the session
//!   a client that opens with `initialize` gets.
//!
//! ## Does not own
//! - The shared write-set fixture and builders (`main`).
//! - The HTTP transport suite (`http`).
//!
//! ## Boundary
//!
//! Changes to stdio framing or stdout purity should normally require changes
//! here. Changes to the write-set fixture should not require changes here.
//!
//! Keep this module focused on stdio transport conformance.

use clio_mcp::bound_tools;
use serde_json::{Value, json};
use std::io::Cursor;

use crate::{mask_volatile, request, rpc, state, tool_call, tools_list, write_set_fixture};

/// Drive a batch of frames through the stdio transport; every output line is
/// one compact JSON-RPC response (stdout purity is asserted inline).
fn run_stdio(frames: &str) -> Vec<Value> {
    let state = state();
    let mut out: Vec<u8> = Vec::new();
    clio_mcp::stdio::serve(&state, Cursor::new(frames.as_bytes().to_vec()), &mut out)
        .expect("stdio");
    let text = String::from_utf8(out).expect("utf8");
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("pure stdout line"))
        .collect()
}

/// The whole write set over stdio, with parity against the in-process
/// dispatcher and isError mirroring gated rejects.
#[test]
fn stdio_write_set_matrix_with_parity() {
    let fixtures = write_set_fixture();
    let direct_state = state();
    let direct: Vec<Value> = fixtures
        .iter()
        .map(|(name, args)| {
            clio_mcp::write_tools::dispatch_in_scope(
                &direct_state,
                name,
                args,
                clio_mcp::ToolScope::Advertised,
            )
        })
        .collect();
    let mut frames = String::new();
    for (i, (name, args)) in fixtures.iter().enumerate() {
        frames.push_str(&tool_call(100 + i as u64, name, args));
        frames.push('\n');
    }
    frames.push_str(&tools_list(300));
    frames.push('\n');
    let responses = run_stdio(&frames);
    assert_eq!(
        responses.len(),
        fixtures.len() + 1,
        "every fixture answered (stdout purity)"
    );
    let tools_list = responses
        .iter()
        .find(|r| r["id"].as_u64() == Some(300))
        .expect("tools/list response");
    let tools = tools_list["result"]["tools"].as_array().expect("tools");
    let bound = bound_tools();
    let expected: Vec<&str> = clio_types::ToolPreset::All
        .tools()
        .into_iter()
        .filter(|name| bound.contains(name))
        .collect();
    assert_eq!(
        tools.len(),
        expected.len(),
        "the selected profile's bound tools are listed"
    );
    for name in expected {
        assert!(tools.iter().any(|t| t["name"].as_str() == Some(name)));
    }
    for (i, (name, _)) in fixtures.iter().enumerate() {
        let response = responses
            .iter()
            .find(|r| r["id"].as_u64() == Some(100 + i as u64))
            .unwrap_or_else(|| panic!("response for fixture `{name}`"));
        let over_stdio = response["result"]["structuredContent"].clone();
        assert_eq!(
            mask_volatile(over_stdio),
            mask_volatile(direct[i].clone()),
            "stdio/direct parity mismatch on `{name}`"
        );
        let is_error = response["result"]["isError"].as_bool().expect("isError");
        let ok = direct[i]["ok"].as_bool().expect("ok");
        assert_eq!(is_error, !ok, "isError mirrors ok for `{name}`");
    }
}

/// The revision removed the handshake: an `initialize` or `ping` that declares
/// the served revision answers as an unknown method, a notification is served
/// silently, and a request that declares the retired revision is refused with
/// the unsupported-version code.
#[test]
fn stdio_removed_handshake_is_unknown_and_notifications_are_silent() {
    let mut frames = String::new();
    frames.push_str(&request(1, "initialize"));
    frames.push('\n');
    frames.push_str(&request(2, "ping"));
    frames.push('\n');
    frames.push_str(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    frames.push('\n');
    frames.push_str(&rpc(
        3,
        "server/discover",
        json!({
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2025-11-25",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }),
    ));
    frames.push('\n');
    let responses = run_stdio(&frames);
    assert_eq!(
        responses.len(),
        3,
        "three requests answered and the notification silent: {responses:?}"
    );
    for (index, method) in [(0, "initialize"), (1, "ping")] {
        assert_eq!(
            responses[index]["error"]["code"],
            json!(-32601),
            "`{method}` was removed from the revision"
        );
        assert!(responses[index].get("result").is_none(), "{method} served");
    }
    let refused = &responses[2];
    assert_eq!(
        refused["error"]["code"],
        json!(-32022),
        "the retired revision is refused: {refused}"
    );
    assert_eq!(
        refused["error"]["data"]["supported"],
        json!([clio_mcp::MCP_PROTOCOL_REVISION])
    );
    assert_eq!(refused["error"]["data"]["requested"], json!("2025-11-25"));
}

/// Cursor and VS Code open with `initialize` and send no request metadata. The
/// handshake opens a session that answers `ping`, lists the tools and calls one.
#[test]
fn stdio_initialize_opens_a_session_that_lists_and_calls_tools() {
    // The opening frames as Cursor sends them; VS Code declares the same revision.
    let frames = [
        rpc(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": { "elicitation": { "form": {} } },
                "clientInfo": { "name": "Cursor", "version": "1.0.0" }
            }),
        ),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
        rpc(2, "tools/list", json!({})),
        rpc(3, "ping", json!({})),
        rpc(
            4,
            "tools/call",
            json!({"name": "persona_get", "arguments": {}}),
        ),
    ];
    let responses = run_stdio(&format!("{}\n", frames.join("\n")));
    assert_eq!(
        responses.len(),
        4,
        "the notification is silent: {responses:?}"
    );

    let opened = &responses[0]["result"];
    assert_eq!(
        opened["protocolVersion"],
        json!("2025-11-25"),
        "{responses:?}"
    );
    assert_eq!(opened["serverInfo"]["name"], json!("clio-mcp"));
    assert_eq!(opened["capabilities"]["tools"]["listChanged"], json!(false));
    assert!(
        opened["instructions"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );

    let tools = responses[1]["result"]["tools"].as_array().expect("tools");
    for name in ["retrieve", "store"] {
        assert!(
            tools.iter().any(|tool| tool["name"] == json!(name)),
            "{name}"
        );
    }
    assert_eq!(responses[2]["result"], json!({}));
    assert_eq!(
        responses[3]["result"]["isError"],
        json!(false),
        "{responses:?}"
    );
}
