// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the exit drain of the stdio session:
//! an item stored before input closes is found by the next session.
//!
//! ## Owns
//! - The end-of-input scenario: a store session, then a retrieve session
//!
//! ## Does not own
//! - The drain itself (`clio_mcp::index_drain`)
//! - The `clio mcp` flag surface (`mcp_cli_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the stdio exit drain.

use super::tests::{Scratch, args_of, opts_with};
use super::*;
use clio_types::ToolGroup;
use serde_json::{Value, json};

const BANK: &str = "exit-drain-bank";
const ITEM: &str = "itm-exit-drain";

/// One `tools/call` request, answered on its own because this revision has no handshake.
#[allow(clippy::needless_pass_by_value)]
fn call(id: u32, name: &str, arguments: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    })
    .to_string()
}

/// Serve one whole session over `input` and return what it wrote.
fn serve(db_url: &str, input: &str) -> String {
    let opts = opts_with(args_of(&["--db", db_url]), &[]);
    let mut out: Vec<u8> = Vec::new();
    assert_eq!(
        mcp_stdio_serve(
            &crate::sigpipe::Serving::for_test(),
            &opts,
            clio_config::Runtime::new(),
            Some(&ToolGroup::ALL[..]),
            None,
            std::io::Cursor::new(input.as_bytes().to_vec()),
            &mut out,
        ),
        ExitCode::SUCCESS
    );
    String::from_utf8(out).expect("utf-8 output")
}

#[test]
fn an_item_stored_before_input_closes_is_found_by_the_next_session() {
    let db = Scratch::new("exit-drain");
    let db_url = format!("sqlite:{}", db.display());
    let store = call(
        1,
        "store",
        json!({
            "item": {
                "id": ITEM,
                "subject_id": ITEM,
                "gist": "exit drain gist",
                "snapshot": {"entity": "exit drain gist", "amount": 1, "date": "2024-01-01"}
            },
            "category": "persona",
            "epistemic_kind": "fact",
            "source_text": "exit drain gist (1 note since 2024-01-01).",
            "bank": BANK,
            "actor": "agent"
        }),
    );
    let stored = serve(&db_url, &format!("{store}\n"));
    assert!(
        stored.contains(ITEM),
        "the store session did not write the item: {stored}"
    );
    let find = call(
        2,
        "retrieve",
        json!({"query": "exit drain gist", "bank": BANK}),
    );
    let found = serve(&db_url, &format!("{find}\n"));
    assert!(
        found.contains(ITEM),
        "the next session missed the stored item: {found}"
    );
}
