// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the `sync_dead_letter_list` tool over MCP on both
//! backends: its rows, page bounds, published schema, and bank gate.
//!
//! ## Owns
//! - The list envelope, the absence of content, and the refusals it shares with
//!   `sync_status`
//!
//! ## Does not own
//! - The read and its order (`dead_letter_page_tests` of `clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when the tool's arguments, envelope, or gate change.
//!
//! Test-only. Never compiled into production builds.

use crate::principal::Principal;
use crate::runtime::{McpOpenOptions, McpState};
use crate::sync_tools::sync_tools_test_support_tests::state;
use crate::write_tools::dispatch;
use clio_store::{DeadLetterStatus, ScopedSchema, SyncDeadLetterRow, lock_pg_test};
use clio_types::Actor;
use serde_json::{Value, json};

const TOOL: &str = "sync_dead_letter_list";
const MINE: &str = "bank-mcp";
const OTHER: &str = "bank-other";

fn set_aside(state: &McpState, bank: &str, id: &str, first_seen: &str) {
    state
        .sync
        .dead_letter_open(&SyncDeadLetterRow {
            sync_mutation_id: id.into(),
            bank_id: bank.into(),
            reason_code: "erased_subject".into(),
            detail: "secret-detail".into(),
            envelope_json: r#"{"content":"secret-envelope"}"#.into(),
            status: DeadLetterStatus::Open,
            first_seen: first_seen.into(),
            last_error: Some("secret-error".into()),
            updated_at: None,
            copy_owner: None,
        })
        .expect("dead letter");
}

fn row(bank: &str, id: &str, first_seen: &str) -> Value {
    json!({"sync_mutation_id": id, "bank_id": bank,
           "reason_code": "erased_subject", "first_seen": first_seen})
}

/// Call the tool and require a success that its declared output schema accepts.
fn list(state: &McpState, args: &Value) -> Value {
    let out = dispatch(state, TOOL, args);
    assert_eq!(out["ok"], json!(true), "{out}");
    let schema = crate::schema_output_defs::output_schema(TOOL).expect("a declared output schema");
    assert!(jsonschema::is_valid(schema, &out), "{out}");
    out
}

fn lists_without_content(state: &McpState) {
    set_aside(state, MINE, "m-2", "2026-01-02T00:00:00Z");
    set_aside(state, OTHER, "m-1", "2026-01-01T00:00:00Z");

    let own = list(state, &json!({}));
    assert_eq!(
        own["dead_letters"],
        json!([row(MINE, "m-2", "2026-01-02T00:00:00Z")])
    );
    assert_eq!(
        (&own["total"], &own["limit"], &own["offset"]),
        (&json!(1), &json!(50), &json!(0))
    );
    let both = list(state, &json!({"banks": [MINE, OTHER], "limit": 1000}));
    assert_eq!(
        both["dead_letters"],
        json!([
            row(OTHER, "m-1", "2026-01-01T00:00:00Z"),
            row(MINE, "m-2", "2026-01-02T00:00:00Z")
        ])
    );
    assert_eq!((&both["total"], &both["limit"]), (&json!(2), &json!(200)));
    let second = list(
        state,
        &json!({"banks": [MINE, OTHER], "limit": 1, "offset": 1}),
    );
    assert_eq!(second["dead_letters"][0]["sync_mutation_id"], json!("m-2"));
    assert!(!both.to_string().contains("secret"), "{both}");
}

/// The list and `sync_status` answer each of these banks with the same refusal.
fn refuses_what_sync_status_refuses(state: &McpState) {
    set_aside(state, OTHER, "m-1", "2026-01-01T00:00:00Z");
    let bound = state.with_principal(Principal::new(
        "sync-reader".into(),
        Actor::Harness,
        vec![MINE.into()],
    ));
    for (who, banks, code) in [
        (&bound, json!([OTHER]), "forbidden"),
        (&bound, json!([MINE, OTHER]), "forbidden"),
        (&bound, json!(["shared"]), "forbidden"),
        (state, json!(["shared"]), "forbidden"),
        (state, json!([""]), "invalid_argument"),
        (state, json!("bank-mcp"), "invalid_argument"),
    ] {
        let listed = dispatch(who, TOOL, &json!({ "banks": banks }));
        let status = dispatch(who, "sync_status", &json!({ "banks": banks }));
        assert_eq!(listed["code"], json!(code), "{banks}: {listed}");
        assert_eq!(listed, status, "{banks}");
    }
    assert_eq!(list(&bound, &json!({}))["total"], json!(0));
}

#[test]
fn sqlite_lists_the_open_dead_letters_without_content() {
    lists_without_content(&state());
}

#[test]
fn sqlite_list_refuses_what_sync_status_refuses() {
    refuses_what_sync_status_refuses(&state());
}

#[test]
fn postgres_dead_letter_list_answers_like_sqlite() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the dead-letter list test") else {
        return;
    };
    let _guard = lock_pg_test();
    for case in [lists_without_content, refuses_what_sync_status_refuses] {
        let schema = ScopedSchema::new(&url);
        let keys = std::env::temp_dir().join(format!(
            "clio-dead-letter-keys-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        let state = McpState::open_with_effective(
            &McpOpenOptions {
                backend: "postgres".into(),
                database_url: schema.url().into(),
                default_bank: MINE.into(),
                default_actor: Actor::Agent,
                kms_path: Some(keys.clone()),
                ..McpOpenOptions::default()
            },
            &json!({ "mcp": { "tool_profile": "all" } }),
        )
        .expect("open the PostgreSQL state");
        case(&state);
        let _ = std::fs::remove_file(keys);
    }
}
