// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of what an erasure retry answers
//! over MCP: a copy row it cannot read, a finished run whose report cannot be
//! read, the code and the advice of an unfinished run, a peer that is still
//! open, and the published output schemas. It also covers the same unread report
//! of the other request tools. Each case runs on SQLite and PostgreSQL.
//!
//! ## Owns
//! - The unknown required action, refused at the write and harmless in a retry
//! - The code and the message of an unfinished erasure
//! - The unread report of every request tool that writes
//! - An erasure beside a stored request that cannot be decoded
//! - The check that the output schemas list every returned field
//!
//! ## Does not own
//! - The erasure run itself (`clio-compliance`)
//! - The bank grant of an erasure (`erase_scope_tests.rs`)
//!
//! ## Boundary
//!
//! Changes to the answer of an erasure retry, or to what a request tool answers
//! when it cannot read its report, should normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use super::subject_request_tools_scenario_tests::{add_pending_peer, call, state, store_item};
use super::subject_request_tools_tests::{erase_journal_serial, unique_subject};
use super::unfinished_as_failure;
use crate::runtime::{McpOpenOptions, McpState};
use clio_store::{CopyInventoryRow, DurableRequestRow, ScopedSchema, lock_pg_test};
use clio_types::Actor;
use serde_json::{Value, json};

const BANK: &str = "subject-request-scenario-bank";

/// Open the erasure request `request` of `BANK`, for `subject` when one is named.
fn start(state: &McpState, request: &str, subject: Option<&str>) {
    let mut args = json!({"bank": BANK, "kind": "erasure", "request_id": request});
    if let Some(subject) = subject {
        args["subject_id"] = json!(subject);
    }
    let started = call(state, "subject_request_start", args);
    assert_eq!(started["ok"], json!(true), "{started}");
}

/// Erase `subject` under `request` with `tool`.
fn erase(state: &McpState, tool: &str, request: &str, subject: &str) -> Value {
    call(
        state,
        tool,
        json!({"bank": BANK, "request_id": request, "subject_id": subject,
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    )
}

/// Store a copy row of `request` whose required action is unknown.
fn save_unreadable_copy(state: &McpState, request: &str) {
    state
        .copies
        .save(&CopyInventoryRow {
            copy_id: unique_subject("copy-unknown"),
            request_id: request.to_owned(),
            custody: "clio".to_owned(),
            owner: "harness".to_owned(),
            required_action: "shred".to_owned(),
            state: "pending".to_owned(),
            exception_reason: None,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .expect("the store keeps the row as it is");
}

/// Erase a subject with `tool` after `prepare` changed its open request.
fn erase_prepared(state: &McpState, tool: &str, prepare: impl FnOnce(&str, &str)) -> Value {
    let (request, subject) = (unique_subject("unread-request"), unique_subject("unread"));
    store_item(state, &unique_subject("item"), &subject, BANK);
    start(state, &request, Some(&subject));
    prepare(&request, &subject);
    let answer = erase(state, tool, &request, &subject);
    assert!(
        state
            .compliance
            .subject_dek_destroyed(BANK, &subject)
            .unwrap(),
        "{tool}: {answer}"
    );
    answer
}

/// Erase a subject with `tool` while the request has a stored copy row whose
/// required action is unknown.
fn erase_with_an_unreadable_copy(state: &McpState, tool: &str) -> Value {
    erase_prepared(state, tool, |request, _| {
        save_unreadable_copy(state, request);
    })
}

/// A request covers a bank and erased one subject. The answer to a retry of it
/// for another subject.
fn retry_for_another_subject(state: &McpState) -> Value {
    let request = unique_subject("bank-request");
    let [first, second] = ["first", "second"].map(unique_subject);
    start(state, &request, None);
    store_item(state, &unique_subject("item"), &first, BANK);
    let erased = erase(state, "subject_request_retry", &request, &first);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    store_item(state, &unique_subject("item"), &second, BANK);
    erase(state, "subject_request_retry", &request, &second)
}

fn a_copy_with_an_unknown_required_action_is_refused(state: &McpState) {
    let request = unique_subject("copy-request");
    start(state, &request, None);
    let refused = call(
        state,
        "subject_request_copy",
        json!({"bank": BANK, "request_id": request, "copy_id": "copy-unknown",
               "custody": "clio", "owner": "harness", "required_action": "shred",
               "state": "pending"}),
    );
    assert_eq!(refused["code"], json!("invalid_argument"), "{refused}");
    assert_eq!(state.copies.load_all().unwrap(), []);
}

fn an_unreadable_copy_row_does_not_stop_the_erasure(state: &McpState) {
    for tool in ["subject_request_retry", "erase_request"] {
        erase_with_an_unreadable_copy(state, tool);
    }
}

fn a_finished_erasure_with_an_unread_report_is_done(state: &McpState) {
    let done = erase_with_an_unreadable_copy(state, "subject_request_retry");
    assert_eq!(done["ok"], json!(true), "{done}");
    assert_eq!(done["unfinished_reason"], Value::Null, "{done}");
    assert_eq!(done["erased_banks"], json!([BANK]), "{done}");
    assert_eq!(done["effects_before"], json!(0), "{done}");
    assert_eq!(done["effects_after"], json!(1), "{done}");
    let unread = done["report_unread_reason"].as_str().expect("a reason");
    assert!(unread.contains("copy-unknown"), "{done}");
}

fn an_unfinished_erasure_keeps_its_code_and_says_what_to_do(state: &McpState) {
    let other = retry_for_another_subject(state);
    assert_eq!(other["ok"], json!(false), "{other}");
    assert_eq!(other["code"], json!("invalid_argument"), "{other}");
    let message = other["message"].as_str().expect("a message");
    assert!(message.contains("use a new request id"), "{message}");
    assert!(!message.contains("run it again"), "{message}");

    for (code, advice) in [
        ("storage_busy", "(stopped); run it again"),
        (
            "forbidden",
            "(stopped); if another bank started to hold the subject, use a new request id, \
             otherwise remove the cause and run it again",
        ),
        ("internal", "(stopped); remove the cause and run it again"),
    ] {
        let answer = unfinished_as_failure(
            json!({"ok": true, "code": code, "unfinished_reason": "stopped"}),
        );
        assert_eq!(answer["ok"], json!(false), "{answer}");
        assert_eq!(answer["code"], json!(code), "{answer}");
        let message = answer["message"].as_str().expect("a message");
        assert!(message.ends_with(advice), "{message}");
    }
}

fn the_output_schemas_list_every_field_of_an_erasure(state: &McpState) {
    let answers = [
        erase_with_an_unreadable_copy(state, "erase_request"),
        retry_for_another_subject(state),
    ];
    for tool in ["erase_request", "subject_request_retry"] {
        for answer in &answers {
            assert_lists_every_field(tool, answer);
        }
    }
}

/// A peer that is still open keeps the erasure unfinished, also when the status
/// cannot be read after the run.
fn an_erasure_with_an_open_peer_is_unfinished(state: &McpState) {
    for unreadable in [false, true] {
        let answer = erase_prepared(state, "subject_request_retry", |request, subject| {
            store_item(state, &unique_subject("item"), subject, "open-peer-bank");
            add_pending_peer(state, request, "open-peer-bank");
            if unreadable {
                save_unreadable_copy(state, request);
            }
        });
        assert_eq!(answer["ok"], json!(false), "{answer}");
        assert_eq!(answer["code"], json!("forbidden"), "{answer}");
        let reason = answer["unfinished_reason"].as_str().expect("a reason");
        assert!(reason.contains("still open"), "{answer}");
        let erased = answer["erased_banks"].as_array().expect("banks");
        assert!(erased.contains(&json!(BANK)), "{answer}");
        assert_eq!(
            answer["report_unread_reason"].is_string(),
            unreadable,
            "{answer}"
        );
    }
}

/// A stored request that cannot be decoded blocks no other request.
fn an_undecodable_request_does_not_stop_another_erasure(state: &McpState) {
    state
        .durable
        .save(&DurableRequestRow {
            request_id: unique_subject("broken-request"),
            kind: "\"erasure\"".to_owned(),
            state: "\"in_progress\"".to_owned(),
            scope: "{}".to_owned(),
            deadline: None,
            record: "{}".to_owned(),
            opened_at: None,
            finished_at: None,
        })
        .expect("the store keeps the row as it is");
    let subject = unique_subject("beside-broken");
    store_item(state, &unique_subject("item"), &subject, BANK);
    let request = unique_subject("new-request");
    let erased = erase(state, "erase_request", &request, &subject);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_eq!(erased["erased_banks"], json!([BANK]), "{erased}");
}

/// A request tool that made its change answers with a success when it cannot
/// read the report after it, and its output schema lists every field.
fn a_saved_change_with_an_unread_report_is_a_success(state: &McpState) {
    let request = unique_subject("write-request");
    start(state, &request, None);
    add_pending_peer(state, &request, "open-peer-bank");
    // A second start adds the action row of the peer.
    start(state, &request, None);
    let status = call(
        state,
        "subject_request_status",
        json!({"bank": BANK, "request_id": request}),
    );
    assert_eq!(status["ok"], json!(true), "{status}");
    save_unreadable_copy(state, &request);
    for (tool, args) in [
        ("subject_request_start", json!({"kind": "erasure"})),
        (
            "subject_request_copy",
            json!({"copy_id": "copy-known", "custody": "clio", "owner": "harness",
                   "required_action": "erase", "state": "pending"}),
        ),
        ("subject_request_exception", json!({"reason": "approved"})),
        (
            "subject_request_path_complete",
            json!({"product_path": "items"}),
        ),
        ("subject_request_peer_retry", json!({})),
        (
            "subject_request_peer_disposition",
            json!({"peer_id": "open-peer-bank", "disposition": "unknown"}),
        ),
    ] {
        let mut args = args;
        args["bank"] = json!(BANK);
        args["request_id"] = json!(request);
        let answer = call(state, tool, args);
        assert_eq!(answer["ok"], json!(true), "{tool}: {answer}");
        let unread = answer["report_unread_reason"].as_str().expect("a reason");
        assert!(unread.contains("copy-unknown"), "{tool}: {answer}");
        assert_lists_every_field(tool, &answer);
    }
    assert_lists_every_field("subject_request_status", &status);
    let copies = state.copies.load_all().unwrap();
    assert!(copies.iter().any(|row| row.copy_id == "copy-known"));
    let row = state.durable.load(&request).unwrap().expect("the request");
    assert!(row.record.contains("approved"), "{}", row.record);
    assert!(row.record.contains("items"), "{}", row.record);
}

/// The output schema of `tool` lists every field of `answer`.
fn assert_lists_every_field(tool: &str, answer: &Value) {
    let schema = crate::schema_output_defs::output_schema(tool).expect("declared schema");
    let declared = schema["properties"].as_object().expect("properties");
    for field in answer.as_object().expect("an object").keys() {
        assert!(declared.contains_key(field), "{tool} does not list {field}");
    }
}

/// Every request tool that answers with the status report lists the same fields.
#[test]
fn the_output_schemas_of_the_request_tools_list_the_report_fields() {
    for tool in [
        "subject_request_start",
        "subject_request_copy",
        "subject_request_exception",
        "subject_request_path_complete",
        "subject_request_close",
        "subject_request_peer_retry",
        "subject_request_peer_disposition",
    ] {
        assert_lists_every_field(
            tool,
            &json!({"exception": null, "report_unread_reason": ""}),
        );
    }
    assert_lists_every_field("subject_request_status", &json!({"exception": null}));
}

const CASES: [fn(&McpState); 8] = [
    a_copy_with_an_unknown_required_action_is_refused,
    an_unreadable_copy_row_does_not_stop_the_erasure,
    a_finished_erasure_with_an_unread_report_is_done,
    an_unfinished_erasure_keeps_its_code_and_says_what_to_do,
    the_output_schemas_list_every_field_of_an_erasure,
    an_erasure_with_an_open_peer_is_unfinished,
    an_undecodable_request_does_not_stop_another_erasure,
    a_saved_change_with_an_unread_report_is_a_success,
];

fn on_sqlite(case: fn(&McpState)) {
    let _serial = erase_journal_serial();
    case(&state());
}

#[test]
fn sqlite_a_copy_with_an_unknown_required_action_is_refused() {
    on_sqlite(a_copy_with_an_unknown_required_action_is_refused);
}

#[test]
fn sqlite_an_unreadable_copy_row_does_not_stop_the_erasure() {
    on_sqlite(an_unreadable_copy_row_does_not_stop_the_erasure);
}

#[test]
fn sqlite_a_finished_erasure_with_an_unread_report_is_done() {
    on_sqlite(a_finished_erasure_with_an_unread_report_is_done);
}

#[test]
fn sqlite_an_unfinished_erasure_keeps_its_code_and_says_what_to_do() {
    on_sqlite(an_unfinished_erasure_keeps_its_code_and_says_what_to_do);
}

#[test]
fn sqlite_the_output_schemas_list_every_field_of_an_erasure() {
    on_sqlite(the_output_schemas_list_every_field_of_an_erasure);
}

#[test]
fn sqlite_an_erasure_with_an_open_peer_is_unfinished() {
    on_sqlite(an_erasure_with_an_open_peer_is_unfinished);
}

#[test]
fn sqlite_an_undecodable_request_does_not_stop_another_erasure() {
    on_sqlite(an_undecodable_request_does_not_stop_another_erasure);
}

#[test]
fn sqlite_a_saved_change_with_an_unread_report_is_a_success() {
    on_sqlite(a_saved_change_with_an_unread_report_is_a_success);
}

#[test]
fn postgres_answers_an_erasure_retry_like_sqlite() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the erasure retry test") else {
        return;
    };
    let _guard = lock_pg_test();
    let _serial = erase_journal_serial();
    for case in CASES {
        let schema = ScopedSchema::new(&url);
        let keys = std::env::temp_dir().join(unique_subject("clio-erase-retry-keys"));
        let state = McpState::open_with_effective(
            &McpOpenOptions {
                backend: "postgres".into(),
                database_url: schema.url().into(),
                default_bank: BANK.into(),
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
