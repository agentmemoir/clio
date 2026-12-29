// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the compliance list tools over MCP on both backends: their
//! answers, their paging, their actor gate, and the bank grant.
//!
//! ## Owns
//! - The end-to-end answers of the four list tools and of the status read
//! - The refusal of an agent and of a credential for another bank, per tool
//! - The silence of `subject_banks` about a bank outside the grant
//!
//! ## Does not own
//! - The order and folding of the rows (`clio-compliance`)
//!
//! ## Boundary
//!
//! Tests here break when a list tool's envelope, gate, or grant filter changes.
//!
//! Test-only. Never compiled into production builds.

use crate::principal::Principal;
use crate::runtime::{McpOpenOptions, McpState};
use crate::subject_request_tools::subject_request_tools_scenario_tests::{call, state, store_item};
use crate::subject_request_tools::subject_request_tools_tests::{
    erase_journal_serial, unique_subject,
};
use clio_store::{ScopedSchema, lock_pg_test};
use clio_types::Actor;
use serde_json::{Value, json};

const MINE: &str = "compliance-read-mine";
const OTHER: &str = "compliance-read-other";
/// A bank that holds a request and no other row, so no catalog lists it.
const BARE: &str = "compliance-read-bare";

/// Every list tool with the arguments it needs.
fn list_calls(bank: &str) -> [(&'static str, Value); 4] {
    [
        ("subject_request_list", json!({"bank": bank})),
        ("erasure_list", json!({"bank": bank})),
        ("subject_list", json!({"bank": bank})),
        ("subject_banks", json!({"bank": bank, "subject_id": "s"})),
    ]
}

/// Call `name` and require a success that its declared output schema accepts.
fn ok(state: &McpState, name: &str, args: Value) -> Value {
    let out = call(state, name, args);
    assert_eq!(out["ok"], json!(true), "{name}: {out}");
    let schema = crate::schema_output_defs::output_schema(name).expect("a declared output schema");
    assert!(jsonschema::is_valid(schema, &out), "{name}: {out}");
    out
}

fn start(state: &McpState, bank: &str, request: &str, subject: &str) {
    ok_change(
        state,
        "subject_request_start",
        json!({"bank": bank, "kind": "erasure", "request_id": request, "subject_id": subject,
               "verification": "verified", "deadline": "2026-02-01T00:00:00Z"}),
    );
}

fn ok_change(state: &McpState, name: &str, args: Value) {
    let out = call(state, name, args);
    assert_eq!(out["ok"], json!(true), "{name}: {out}");
}

fn bound(state: &McpState, actor: Actor) -> McpState {
    state.with_principal(Principal::new(
        "compliance-read".into(),
        actor,
        vec![MINE.into()],
    ))
}

/// Every list tool and the status read, before and after one erasure.
fn lists_answer_for_one_bank(state: &McpState) {
    let (gone, kept) = (unique_subject("read-gone"), unique_subject("read-kept"));
    store_item(state, "itm-read-gone", &gone, MINE);
    store_item(state, "itm-read-kept", &kept, OTHER);
    start(state, MINE, "req-read-1", &gone);
    start(state, MINE, "req-read-2", &kept);
    start(state, BARE, "req-read-bare", "nobody");

    let subjects = ok(state, "subject_list", json!({"bank": MINE}));
    assert_eq!(
        subjects["subjects"],
        json!([{"subject_id": gone, "item_count": 1}])
    );
    assert_eq!(
        (&subjects["total"], &subjects["limit"], &subjects["offset"]),
        (&json!(1), &json!(50), &json!(0))
    );
    let banks = ok(
        state,
        "subject_banks",
        json!({"bank": MINE, "subject_id": kept}),
    );
    assert_eq!(
        (&banks["banks"], &banks["total"]),
        (&json!([OTHER]), &json!(1))
    );

    let requests = ok(
        state,
        "subject_request_list",
        json!({"bank": MINE, "limit": 1, "offset": 1}),
    );
    assert_eq!(
        (&requests["total"], &requests["limit"]),
        (&json!(2), &json!(1))
    );
    let row = &requests["requests"][0];
    assert_eq!(row["request_id"], json!("req-read-2"), "{requests}");
    assert!(
        row["opened_at"].is_string() && row["finished_at"].is_null(),
        "{row}"
    );
    assert_eq!(row["deadline"], json!("2026-02-01T00:00:00Z"));
    let bare = ok(
        state,
        "subject_request_list",
        json!({"bank": BARE, "limit": 900}),
    );
    assert_eq!(
        (&bare["total"], &bare["limit"]),
        (&json!(1), &json!(200)),
        "{bare}"
    );

    let status = json!({"bank": MINE, "request_id": "req-read-1"});
    let before = ok(state, "subject_request_status", status.clone());
    assert_eq!(
        (&before["copies"], &before["legal_bases"]),
        (&json!([]), &json!([]))
    );
    ok_change(
        state,
        "subject_request_copy",
        json!({"bank": MINE, "request_id": "req-read-1", "copy_id": "copy-read",
               "custody": "clio", "owner": "harness", "required_action": "erase",
               "state": "done", "updated_at": "2026-01-01T00:00:00Z"}),
    );
    ok_change(
        state,
        "subject_request_retry",
        json!({"bank": MINE, "request_id": "req-read-1", "subject_id": gone,
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    );
    let after = call(state, "subject_request_status", status);
    assert_eq!(after["copies"][0]["copy_id"], json!("copy-read"), "{after}");
    assert_eq!(after["legal_bases"], json!(["GDPR_ART_17"]), "{after}");
    assert_eq!(after["opened_at"], before["opened_at"]);

    let erasures = ok(state, "erasure_list", json!({"bank": MINE}));
    let row = &erasures["erasures"][0];
    assert_eq!(erasures["total"], json!(1), "{erasures}");
    assert_eq!(
        (
            &row["request_id"],
            &row["legal_basis"],
            &row["item_count"],
            &row["categories"]
        ),
        (
            &json!("req-read-1"),
            &json!("GDPR_ART_17"),
            &json!(1),
            &json!(["persona"])
        ),
        "{erasures}"
    );
    let text = erasures.to_string();
    assert!(
        !text.contains(&gone) && !text.contains("itm-read-gone"),
        "{text}"
    );
    let subjects = ok(state, "subject_list", json!({"bank": MINE}));
    assert_eq!(subjects["subjects"], json!([]), "{subjects}");
}

/// A subject one bank outside the grant holds answers as one no bank holds.
fn subject_banks_is_silent_about_other_banks(state: &McpState) {
    store_item(state, "itm-silent-both", "silent-both", MINE);
    store_item(state, "itm-silent-both-other", "silent-both", OTHER);
    let mine = bound(state, Actor::Harness);
    let banks = |subject: &str| {
        ok(
            &mine,
            "subject_banks",
            json!({"bank": MINE, "subject_id": subject}),
        )
    };
    assert_eq!(banks("silent-both")["banks"], json!([MINE]));
    assert_eq!(banks("silent-both")["total"], json!(1));
    store_item(
        state,
        "itm-silent-other",
        "silent-other",
        "compliance-read-third",
    );
    assert_eq!(banks("silent-other"), banks("silent-nowhere"));
}

fn each_list_refuses_an_agent_and_another_bank(state: &McpState) {
    let (agent, mine) = (bound(state, Actor::Agent), bound(state, Actor::Harness));
    for (name, args) in list_calls(MINE) {
        ok(&mine, name, args.clone());
        let refused = call(&agent, name, args.clone());
        assert_eq!(refused["code"], json!("forbidden"), "{name}: {refused}");
        let mut lowered = args;
        lowered["actor"] = json!("agent");
        let refused = call(state, name, lowered);
        assert_eq!(refused["code"], json!("forbidden"), "{name}: {refused}");
    }
    for (name, args) in list_calls(OTHER) {
        let refused = call(&mine, name, args);
        assert_eq!(refused["code"], json!("forbidden"), "{name}: {refused}");
    }
}

const CASES: [fn(&McpState); 3] = [
    lists_answer_for_one_bank,
    subject_banks_is_silent_about_other_banks,
    each_list_refuses_an_agent_and_another_bank,
];

#[test]
fn sqlite_compliance_lists_answer_for_one_bank() {
    let _serial = erase_journal_serial();
    lists_answer_for_one_bank(&state());
}

#[test]
fn sqlite_subject_banks_is_silent_about_other_banks() {
    subject_banks_is_silent_about_other_banks(&state());
}

#[test]
fn sqlite_each_list_refuses_an_agent_and_another_bank() {
    each_list_refuses_an_agent_and_another_bank(&state());
}

#[test]
fn subject_banks_needs_a_subject() {
    let refused = call(&state(), "subject_banks", json!({"bank": MINE}));
    assert_eq!(refused["code"], json!("invalid_argument"), "{refused}");
}

#[test]
fn postgres_compliance_lists_answer_like_sqlite() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the compliance list test") else {
        return;
    };
    let _guard = lock_pg_test();
    let _serial = erase_journal_serial();
    for case in CASES {
        let schema = ScopedSchema::new(&url);
        let keys = std::env::temp_dir().join(unique_subject("clio-compliance-read-keys"));
        let state = McpState::open_with_effective(
            &McpOpenOptions {
                backend: "postgres".into(),
                database_url: schema.url().into(),
                default_bank: MINE.into(),
                default_actor: Actor::Harness,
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
