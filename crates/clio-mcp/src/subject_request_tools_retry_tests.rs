// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of what an erasure retry answers
//! over MCP: a copy row it cannot read, a finished run whose report cannot be
//! read, the code and the advice of an unfinished run, and the published
//! output schema of the answer.
//!
//! ## Owns
//! - The unknown required action, refused at the write and harmless in a retry
//! - The code and the message of an unfinished erasure
//! - The check that the output schemas list every returned field
//!
//! ## Does not own
//! - The erasure run itself (`clio-compliance`)
//! - The bank grant of an erasure (`erase_scope_tests.rs`)
//!
//! ## Boundary
//!
//! Changes to the answer of an erasure retry should normally require changes
//! here. Changes to the other request tools should not.
//!
//! Test-only. Never compiled into production builds.

use super::subject_request_tools_scenario_tests::{call, state, store_item};
use super::subject_request_tools_tests::{erase_journal_serial, unique_subject};
use super::unfinished_as_failure;
use crate::runtime::McpState;
use clio_store::CopyInventoryRow;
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

/// Erase a subject with `tool` while the request has a stored copy row whose
/// required action is unknown.
fn erase_with_an_unreadable_copy(tool: &str) -> Value {
    let state = state();
    let (request, subject) = (unique_subject("unread-request"), unique_subject("unread"));
    store_item(&state, &unique_subject("item"), &subject, BANK);
    start(&state, &request, Some(&subject));
    state
        .copies
        .save(&CopyInventoryRow {
            copy_id: "copy-unknown".to_owned(),
            request_id: request.clone(),
            custody: "clio".to_owned(),
            owner: "harness".to_owned(),
            required_action: "shred".to_owned(),
            state: "pending".to_owned(),
            exception_reason: None,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .expect("the store keeps the row as it is");
    let answer = erase(&state, tool, &request, &subject);
    assert!(
        state
            .compliance
            .subject_dek_destroyed(BANK, &subject)
            .unwrap(),
        "{tool}: {answer}"
    );
    answer
}

/// A request covers a bank and erased one subject. The answer to a retry of it
/// for another subject.
fn retry_for_another_subject() -> Value {
    let state = state();
    let request = unique_subject("bank-request");
    let [first, second] = ["first", "second"].map(unique_subject);
    start(&state, &request, None);
    store_item(&state, &unique_subject("item"), &first, BANK);
    let erased = erase(&state, "subject_request_retry", &request, &first);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    store_item(&state, &unique_subject("item"), &second, BANK);
    erase(&state, "subject_request_retry", &request, &second)
}

#[test]
fn a_copy_with_an_unknown_required_action_is_refused() {
    let state = state();
    let request = unique_subject("copy-request");
    start(&state, &request, None);
    let refused = call(
        &state,
        "subject_request_copy",
        json!({"bank": BANK, "request_id": request, "copy_id": "copy-unknown",
               "custody": "clio", "owner": "harness", "required_action": "shred",
               "state": "pending"}),
    );
    assert_eq!(refused["code"], json!("invalid_argument"), "{refused}");
    assert_eq!(state.copies.load_all().unwrap(), []);
}

#[test]
fn an_unreadable_copy_row_does_not_stop_the_erasure() {
    let _serial = erase_journal_serial();
    for tool in ["subject_request_retry", "erase_request"] {
        erase_with_an_unreadable_copy(tool);
    }
}

#[test]
fn a_finished_erasure_with_an_unread_report_is_done() {
    let _serial = erase_journal_serial();
    let done = erase_with_an_unreadable_copy("subject_request_retry");
    assert_eq!(done["ok"], json!(true), "{done}");
    assert_eq!(done["unfinished_reason"], Value::Null, "{done}");
    assert_eq!(done["erased_banks"], json!([BANK]), "{done}");
    assert_eq!(done["effects_before"], json!(0), "{done}");
    assert_eq!(done["effects_after"], json!(1), "{done}");
    let unread = done["report_unread_reason"].as_str().expect("a reason");
    assert!(unread.contains("copy-unknown"), "{done}");
}

#[test]
fn an_unfinished_erasure_keeps_its_code_and_says_what_to_do() {
    let _serial = erase_journal_serial();
    let other = retry_for_another_subject();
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

#[test]
fn the_output_schemas_list_every_field_of_an_erasure() {
    let _serial = erase_journal_serial();
    let answers = [
        erase_with_an_unreadable_copy("erase_request"),
        retry_for_another_subject(),
    ];
    for tool in ["erase_request", "subject_request_retry"] {
        let schema = crate::schema_output_defs::output_schema(tool).expect("declared schema");
        let declared = schema["properties"].as_object().expect("properties");
        for answer in &answers {
            for field in answer.as_object().expect("an object").keys() {
                assert!(declared.contains_key(field), "{tool} does not list {field}");
            }
        }
    }
}
