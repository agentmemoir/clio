// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the exit drain of the stdio session:
//! an item still queued when input closes is found by the next session.
//!
//! ## Owns
//! - The end-of-input scenario: a session that ends with an item queued, then a
//!   retrieve session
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
use serde_json::json;

const BANK: &str = "exit-drain-bank";
const ITEM: &str = "itm-exit-drain";

/// Serve one whole session over `input` and return what it wrote.
fn serve(db_url: &str, input: &str) -> String {
    let opts = opts_with(args_of(&["--db", db_url]), &[]);
    let mut out: Vec<u8> = Vec::new();
    assert_eq!(
        mcp_stdio_serve(
            &crate::sigpipe::Serving::for_test(),
            &opts,
            clio_config::Runtime::new(),
            None,
            None,
            std::io::Cursor::new(input.as_bytes().to_vec()),
            &mut out,
        ),
        ExitCode::SUCCESS
    );
    String::from_utf8(out).expect("utf-8 output")
}

/// The first session ends before the sweeper's first tick, so only the drain at
/// end of input can index the item.
#[test]
fn an_item_queued_when_input_closes_is_found_by_the_next_session() {
    let db = Scratch::new("exit-drain");
    let db_url = format!("sqlite:{}", db.display());
    let state = crate::mcp_tools_flag::open_state_with_runtime(
        &opts_with(args_of(&["--db", &db_url]), &[]),
        clio_config::Runtime::new(),
        None,
        None,
    )
    .expect("state");
    let stored = clio_mcp::write_tools::dispatch_in_scope(
        &state,
        "store",
        &json!({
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
        clio_mcp::ToolScope::Bound,
    );
    assert_eq!(stored["ok"], json!(true), "{stored}");
    drop(state);

    assert_eq!(serve(&db_url, ""), "");

    // A request answered on its own, because this revision has no handshake.
    let find = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "retrieve",
            "arguments": {"query": "exit drain gist", "bank": BANK},
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    let found = serve(&db_url, &format!("{find}\n"));
    assert!(
        found.contains(ITEM),
        "the next session must find it: {found}"
    );
}
