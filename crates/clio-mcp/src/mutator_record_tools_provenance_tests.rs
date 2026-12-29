// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a task version records about its origin,
//! the assistant that wrote it and the memory it came from, on every way a
//! write reaches the server, on SQLite and PostgreSQL.
//!
//! ## Owns
//! - Which name is recorded as the assistant on each transport
//! - Which source memory ids are accepted and refused
//! - What the task reads, export, import and erasure do with both fields
//!
//! ## Does not own
//! - The task gate and versioning (`clio-history`)
//! - The stored columns and their upgrade (`clio-store`)
//!
//! ## Boundary
//!
//! These tests break when the origin rules change; they never change them.
//!
//! Keep this module focused on the two origin fields.

use crate::principal::Principal;
use crate::protocol::McpHandler;
use crate::runtime::{McpOpenOptions, McpState};
use crate::stateless::{self, Transport};
use crate::sync_tools::sync_tools_test_support_tests::TempDir;
use clio_types::Actor;
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "task-origin";

/// Run `scenario` on a fresh SQLite state, then on a fresh PostgreSQL schema.
fn on_each_backend(scenario: fn(&Arc<McpState>)) {
    let run = |options: McpOpenOptions, scratch: &TempDir| {
        let tools = json!({ "mcp": { "tool_profile": "all" } });
        let mut state = McpState::open_with_effective(&options, &tools).expect("state");
        let root = scratch.key().with_file_name("exports");
        std::fs::create_dir_all(&root).expect("export root");
        Arc::get_mut(&mut state)
            .expect("fresh state")
            .set_export_root(root);
        scenario(&state);
    };
    run(McpOpenOptions::default(), &TempDir::new("task-origin"));
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the task origin test") else {
        return;
    };
    let _guard = clio_store::lock_pg_test();
    let schema = clio_store::ScopedSchema::new(&url);
    let scratch = TempDir::new("task-origin-pg");
    let options = McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(scratch.key()),
        ..McpOpenOptions::default()
    };
    run(options, &scratch);
}

/// The payload of a tool result, or the whole answer when there is no result.
fn payload(answer: &Value) -> Value {
    let result = &answer["result"];
    if let Some(structured) = result.get("structuredContent") {
        return structured.clone();
    }
    result["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| answer.clone())
}

/// One stateless `tools/call` over `transport` from a client named `client`.
fn call(
    state: &McpState,
    transport: Transport,
    client: Option<&str>,
    tool: &str,
    arguments: &Value,
) -> Value {
    let mut meta = json!({
        "io.modelcontextprotocol/protocolVersion": crate::MCP_PROTOCOL_REVISION,
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    if let Some(name) = client {
        meta["io.modelcontextprotocol/clientInfo"] = json!({ "name": name, "version": "1" });
    }
    let message = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments, "_meta": meta }
    });
    payload(&stateless::dispatch(state, transport, &message).expect("an answer"))
}

/// A stdio call from a client that gives no name.
fn read(state: &McpState, tool: &str, arguments: &Value) -> Value {
    call(state, Transport::Stdio, None, tool, arguments)
}

fn task(task_id: &str, source: Option<&str>) -> Value {
    let mut arguments = json!({
        "task_id": task_id,
        "definition": "publish the quarterly release notes for the billing service",
        "status": "in_progress",
        "bank": BANK
    });
    if let Some(id) = source {
        arguments["source_memory_id"] = json!(id);
    }
    arguments
}

fn memory(id: &str, bank: &str) -> Value {
    json!({
        "item": {
            "id": id,
            "subject_id": format!("subj-{id}"),
            "gist": "release notes are published on the first Monday",
            "snapshot": {"entity": "release notes", "amount": 1, "date": "2024-01-01"}
        },
        "category": "persona",
        "epistemic_kind": "fact",
        "source_text": "The release notes are published on the first Monday (1 note since 2024-01-01).",
        "bank": bank,
        "actor": "agent"
    })
}

fn remember(state: &McpState, id: &str, bank: &str) {
    let stored = read(state, "store", &memory(id, bank));
    assert_eq!(stored["ok"], json!(true), "{stored}");
}

/// The next version of a task: the gate refuses the same text twice.
fn revised(task_id: &str) -> Value {
    let mut arguments = task(task_id, None);
    arguments["definition"] = json!("draft the upgrade guide for the mobile team");
    arguments
}

fn upsert(state: &McpState, client: Option<&str>, arguments: &Value) -> Value {
    let out = call(state, Transport::Stdio, client, "task_upsert", arguments);
    assert_eq!(out["outcome"], json!("stored"), "{out}");
    out
}

/// The latest version of `task_id` in `bank`, as `task_get` reports it.
fn latest(state: &McpState, task_id: &str, bank: &str) -> Value {
    let out = read(
        state,
        "task_get",
        &json!({"task_id": task_id, "bank": bank}),
    );
    assert!(out["record"].is_object(), "{out}");
    out["record"].clone()
}

/// Both fields are reported, and a version that has neither reports null.
fn assert_origin(record: &Value, assistant: Option<&str>, source: Option<&str>) {
    assert_eq!(record.get("assistant"), Some(&json!(assistant)), "{record}");
    assert_eq!(
        record.get("source_memory_id"),
        Some(&json!(source)),
        "{record}"
    );
}

#[test]
fn the_token_label_is_the_assistant_over_http() {
    on_each_backend(|state| {
        let principal = Principal::new("laptop-token".into(), Actor::Agent, vec![BANK.into()]);
        let bound = state.with_principal(principal);
        let client = Some("another-name");
        let out = call(
            &bound,
            Transport::Http,
            client,
            "task_upsert",
            &task("t", None),
        );
        assert_origin(&out["record"], Some("laptop-token"), None);
        assert_origin(&latest(state, "t", BANK), Some("laptop-token"), None);
    });
}

#[test]
fn the_client_name_is_the_assistant_without_a_token() {
    on_each_backend(|state| {
        for (transport, task_id) in [(Transport::Stdio, "stdio"), (Transport::Http, "http")] {
            let arguments = task(task_id, None);
            call(state, transport, Some("codex"), "task_upsert", &arguments);
            assert_origin(&latest(state, task_id, BANK), Some("codex"), None);
        }
        // A request is read by itself: an earlier one does not name this caller.
        upsert(state, None, &revised("stdio"));
        assert_origin(&latest(state, "stdio", BANK), None, None);
    });
}

#[test]
fn a_handshake_client_is_named_by_what_it_sent_at_initialize() {
    on_each_backend(|state| {
        let request = |id: u64, method: &str, params: &Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
        };
        let initialize = json!({
            "protocolVersion": "2025-11-25",
            "clientInfo": {"name": "desktop-app", "version": "3"}
        });
        let write = json!({"name": "task_upsert", "arguments": task("t", None)});
        let frames = [
            request(1, "initialize", &initialize),
            request(2, "tools/call", &write),
        ];
        let input = std::io::Cursor::new(format!("{}\n", frames.join("\n")).into_bytes());
        let mut output = Vec::new();
        crate::stdio::serve(state, input, &mut output).expect("the frames are served");
        assert_origin(&latest(state, "t", BANK), Some("desktop-app"), None);
    });
}

#[test]
fn a_command_line_write_records_no_assistant() {
    on_each_backend(|state| {
        let handler = McpHandler::new(Arc::clone(state));
        let out = payload(&handler.handle_cli_verb("task_upsert", &task("t", None)));
        assert_eq!(out["outcome"], json!("stored"), "{out}");
        assert_origin(&latest(state, "t", BANK), None, None);
    });
}

#[test]
fn every_task_read_reports_the_origin_of_each_version() {
    on_each_backend(|state| {
        remember(state, "source", BANK);
        upsert(state, Some("first"), &task("t", Some("source")));
        upsert(state, Some("second"), &revised("t"));
        let scope = json!({"task_id": "t", "bank": BANK});
        let history = read(state, "task_history", &scope);
        assert_origin(&history["records"][0], Some("second"), None);
        assert_origin(&history["records"][1], Some("first"), Some("source"));
        let listed = read(state, "task_list", &json!({"bank": BANK}));
        assert_origin(&listed["tasks"][0], Some("second"), None);
    });
}

#[test]
fn a_source_memory_must_be_a_memory_of_the_bank() {
    on_each_backend(|state| {
        remember(state, "elsewhere", "other-bank");
        for id in ["no-such-memory", "elsewhere"] {
            for dry_run in [false, true] {
                let mut arguments = task("t", Some(id));
                arguments["dry_run"] = json!(dry_run);
                let out = call(state, Transport::Stdio, None, "task_upsert", &arguments);
                assert_eq!(out["code"], json!("item_not_found"), "{id}: {out}");
            }
        }
        let missing = read(state, "task_get", &json!({"task_id": "t", "bank": BANK}));
        assert_eq!(missing["code"], json!("not_found"), "{missing}");
    });
}

#[test]
fn a_batch_may_name_a_memory_that_an_earlier_operation_stores() {
    on_each_backend(|state| {
        let batch = |source: &str| {
            let operations = json!([
                {"tool": "store", "params": memory("source", BANK)},
                {"tool": "task_upsert", "params": task("t", Some(source))}
            ]);
            read(state, "batch", &json!({"operations": operations}))
        };
        let refused = batch("no-such-memory");
        assert_eq!(refused["ok"], json!(false), "{refused}");
        assert!(
            refused.to_string().contains("source_memory_id"),
            "{refused}"
        );
        let stored = batch("$ref:0.id");
        assert_eq!(stored["ok"], json!(true), "{stored}");
        assert_origin(&latest(state, "t", BANK), None, Some("source"));
    });
}

#[test]
fn an_export_carries_both_fields() {
    on_each_backend(|state| {
        remember(state, "source", BANK);
        upsert(state, Some("writer"), &task("t", Some("source")));
        let exported = read(
            state,
            "export",
            &json!({"destination": "bundle.json", "bank": BANK, "actor": "harness"}),
        );
        assert_eq!(exported["ok"], json!(true), "{exported}");
        let path = exported["destination"].as_str().expect("destination");
        let text = std::fs::read_to_string(path).expect("bundle");
        let bundle: Value = serde_json::from_str(&text).expect("bundle json");
        assert_origin(
            &bundle["entities"]["tasks"][0],
            Some("writer"),
            Some("source"),
        );
    });
}

#[test]
fn erasure_removes_a_version_and_its_origin() {
    on_each_backend(|state| {
        // A test process shares one erasure journal, so no other test may use
        // the subject this one erases.
        let task_id = format!(
            "erased-{}",
            std::time::UNIX_EPOCH.elapsed().expect("clock").as_nanos()
        );
        remember(state, "source", BANK);
        upsert(state, Some("writer"), &task(&task_id, Some("source")));
        assert_origin(
            &latest(state, &task_id, BANK),
            Some("writer"),
            Some("source"),
        );
        let erased = read(
            state,
            "erase_request",
            &json!({"bank": BANK, "subject_id": task_id, "legal_basis": "GDPR_ART_17",
                    "request_id": format!("erase-{task_id}"), "confirm": true,
                    "actor": "harness"}),
        );
        assert_eq!(erased["ok"], json!(true), "{erased}");
        let scope = json!({"task_id": task_id, "bank": BANK});
        let history = read(state, "task_history", &scope);
        assert_eq!(history["code"], json!("not_found"), "{history}");
    });
}
