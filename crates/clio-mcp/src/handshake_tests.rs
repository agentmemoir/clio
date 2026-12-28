// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the handshake rule over stdio: which frames
//! the handshake answers and which keep the stateless rules.
//!
//! ## Owns
//! - The scenarios before and after `initialize` on one stdio process
//!
//! ## Does not own
//! - The rule itself (see `handshake`)
//! - The client-shaped session over the public transport (see the conformance
//!   target)
//!
//! ## Boundary
//!
//! Changes to what the handshake answers should normally require changes here.
//! Changes to the stateless revision's rules should not.
//!
//! Keep this module focused on the handshake rule.

use crate::stateless_fixtures::{CANDIDATE_FIXTURE_REVISION, required_meta, state};
use serde_json::{Value, json};
use std::io::Cursor;

/// Every answer one stdio process writes for `frames`.
fn serve(frames: &[String]) -> Vec<Value> {
    let mut output = Vec::new();
    crate::stdio::serve(
        &state(),
        Cursor::new(format!("{}\n", frames.join("\n")).into_bytes()),
        &mut output,
    )
    .expect("the stdio transport serves the frames");
    String::from_utf8(output)
        .expect("the transport writes UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("one compact JSON answer per line"))
        .collect()
}

fn frame(id: u64, method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

#[test]
fn a_request_without_metadata_is_served_only_after_initialize() {
    let bare = json!({});
    let answers = serve(&[
        frame(1, "tools/list", &bare),
        json!({ "jsonrpc": "2.0", "method": "initialize" }).to_string(),
        frame(2, "tools/list", &bare),
        frame(3, "initialize", &json!({ "protocolVersion": "1900-01-01" })),
        frame(4, "tools/list", &bare),
        frame(5, "resources/list", &bare),
        "not json".to_owned(),
    ]);
    assert_eq!(answers.len(), 6, "the notification is silent: {answers:?}");
    assert_eq!(answers[0]["error"]["code"], json!(-32602), "{answers:?}");
    assert_eq!(answers[1]["error"]["code"], json!(-32602), "{answers:?}");
    assert_eq!(answers[2]["result"]["protocolVersion"], json!("2025-11-25"));
    assert!(answers[3]["result"]["tools"].is_array(), "{answers:?}");
    assert_eq!(answers[4]["error"]["code"], json!(-32601), "{answers:?}");
    assert_eq!(answers[5]["error"]["code"], json!(-32700), "{answers:?}");
}

#[test]
fn a_request_that_declares_its_revision_keeps_the_stateless_rules() {
    let meta = json!({ "_meta": required_meta(CANDIDATE_FIXTURE_REVISION) });
    let answers = serve(&[
        frame(1, "initialize", &json!({ "protocolVersion": "2025-11-25" })),
        frame(2, "tools/list", &meta),
        frame(3, "ping", &meta),
        frame(
            4,
            "tools/list",
            &json!({ "_meta": required_meta("2025-11-25") }),
        ),
    ]);
    assert_eq!(answers[1]["result"]["resultType"], json!("complete"));
    assert_eq!(answers[2]["error"]["code"], json!(-32601), "{answers:?}");
    assert_eq!(answers[3]["error"]["code"], json!(-32022), "{answers:?}");
}
