// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the compliance list verbs end to end at the CLI level, on
//! SQLite and Postgres.
//!
//! ## Owns
//! - The JSON and text output of each list verb, of the extended
//!   `request-status`, and the refusal of an agent
//!
//! ## Does not own
//! - The rows of a list (`subject_request_reads_tests` of `clio-compliance`)
//! - The bank grant, which the CLI does not carry (`compliance_read_tools_tests`
//!   of `clio-mcp`)
//!
//! ## Boundary
//!
//! Tests here break when a list verb's flags, call, or text view change.
//!
//! Test-only. Never compiled into production builds.

use crate::cli_error::{EXIT_OK, EXIT_OPERATIONAL, EXIT_USAGE};
use crate::cli_read::CliIo;
use crate::cli_read_test_support::{
    call, erase_journal_serial, json_of, state, tokens, unique_subject,
};
use crate::cli_write_test_support::run_write_state;
use crate::compliance_request_cli::run_with_state;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_store::{ScopedSchema, lock_pg_test};
use clio_types::Actor;
use serde_json::{Value, json};
use std::process::ExitCode;
use std::sync::Arc;

const BANK: &str = "compliance-list-bank";
const LISTS: [&[&str]; 4] = [
    &["request-list"],
    &["erasure-list"],
    &["subject-list"],
    &["subject-banks", "--subject-id", "s"],
];

/// Run `args` in the bank under test as `actor`.
fn run(state: &Arc<McpState>, actor: &str, args: &[&str]) -> (ExitCode, String, String) {
    let env = |_key: &str| -> Option<String> { None };
    let (mut out, mut err, mut input) = (Vec::new(), Vec::new(), std::io::empty());
    let mut all = tokens(&args[1..]);
    all.extend(tokens(&["--bank", BANK, "--actor", actor]));
    let code = run_with_state(
        args[0],
        all,
        state,
        &mut CliIo {
            out: &mut out,
            err: &mut err,
            stdin: &mut input,
            is_tty: false,
            no_color: true,
            env: &env,
        },
    );
    let text = |bytes| String::from_utf8(bytes).expect("utf8");
    (code, text(out), text(err))
}

fn ok(state: &Arc<McpState>, args: &[&str]) -> String {
    let (code, out, err) = run(state, "harness", args);
    assert_eq!(code, ExitCode::from(EXIT_OK), "{args:?}: {out}{err}");
    out
}

fn json(state: &Arc<McpState>, args: &[&str]) -> Value {
    json_of(&ok(state, &[args, &["-o", "json"]].concat()))
}

fn remember_without_a_subject(state: &Arc<McpState>) {
    let (code, out, err) = run_write_state(
        "remember",
        &[
            "no subject here",
            "--category",
            "tool_config",
            "--bank",
            BANK,
        ],
        state,
        false,
    );
    assert_eq!(code, ExitCode::SUCCESS, "{out}{err}");
    assert_eq!(json_of(&out)["pass"], json!(true), "{out}");
}

fn lists_report_the_bank(state: &Arc<McpState>) {
    let subject = unique_subject("cli-list");
    let stored = call(
        state,
        "store",
        json!({
            "item": {"id": "itm-cli-list", "subject_id": subject, "gist": "g",
                     "snapshot": {"entity": "g", "amount": 1, "date": "2024-01-01"}},
            "category": "persona", "epistemic_kind": "fact", "bank": BANK,
            "source_text": "The user has g (1 note since 2024-01-01)."
        }),
    );
    assert_eq!(stored["ok"], json!(true), "{stored}");
    for request in ["r1", "r2"] {
        ok(
            state,
            &[
                "request-start",
                "--request-id",
                request,
                "--kind",
                "erasure",
                "--subject-id",
                &subject,
            ],
        );
    }

    remember_without_a_subject(state);

    // The memory without a subject is not listed; the explicit subject is.
    let subjects = json(state, &["subject-list"]);
    assert_eq!(subjects["total"], json!(1), "{subjects}");
    assert_eq!(
        subjects["subjects"],
        json!([{"subject_id": subject, "item_count": 1}])
    );
    assert_eq!(
        ok(state, &["subject-list", "-o", "text"]).trim(),
        format!("subjects: 1 of 1 (offset 0)\n  {subject} items=1")
    );
    let banks = json(state, &["subject-banks", "--subject-id", &subject]);
    assert_eq!(
        (&banks["banks"], &banks["total"]),
        (&json!([BANK]), &json!(1))
    );
    assert_eq!(
        ok(
            state,
            &["subject-banks", "--subject-id", &subject, "-o", "text"]
        )
        .trim(),
        format!("banks: 1 of 1 (offset 0)\n  {BANK}")
    );

    let page = json(state, &["request-list", "--limit", "1", "--offset", "1"]);
    assert_eq!(
        (&page["total"], &page["limit"], &page["offset"]),
        (&json!(2), &json!(1), &json!(1))
    );
    let row = &page["requests"][0];
    assert_eq!(row["request_id"], json!("r2"), "{page}");
    let opened = row["opened_at"].as_str().expect("a start time");
    assert_eq!(
        ok(state, &["request-list", "--offset", "1", "-o", "text"]).trim(),
        format!(
            "requests: 1 of 2 (offset 1)\n  r2 kind=erasure state={} opened_at={opened} finished_at=none",
            row["state"].as_str().expect("an open state")
        )
    );

    let empty = ok(state, &["erasure-list", "-o", "text"]);
    assert_eq!(empty.trim(), "erasures: 0 of 0 (offset 0)");
    ok(
        state,
        &[
            "request-retry",
            "--request-id",
            "r1",
            "--subject-id",
            &subject,
            "--legal-basis",
            "GDPR_ART_17",
            "--confirm",
        ],
    );
    let status = json(state, &["request-status", "--request-id", "r1"]);
    assert_eq!(status["legal_bases"], json!(["GDPR_ART_17"]), "{status}");
    assert_eq!(status["copies"], json!([]), "{status}");
    assert!(status["opened_at"].is_string(), "{status}");
    let erasures = json(state, &["erasure-list"]);
    let row = &erasures["erasures"][0];
    assert_eq!(
        (&erasures["total"], &row["request_id"]),
        (&json!(1), &json!("r1"))
    );
    let text = ok(state, &["erasure-list", "-o", "text"]);
    assert!(
        text.contains(&format!(
            "\n  {} request=r1 subject_hash={} legal_basis=GDPR_ART_17 reason_code=",
            row["erased_at"].as_str().expect("an erasure time"),
            row["subject_hash"].as_str().expect("a hash")
        )) && text.trim().ends_with("items=1 categories=persona"),
        "{text}"
    );
    assert!(!text.contains(&subject), "{text}");
}

#[test]
fn sqlite_compliance_lists_report_the_bank() {
    let _serial = erase_journal_serial();
    lists_report_the_bank(&state());
}

#[test]
fn postgres_compliance_lists_report_the_bank() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the compliance list verbs") else {
        return;
    };
    let _serial = erase_journal_serial();
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let keys = std::env::temp_dir().join(unique_subject("clio-compliance-list-keys"));
    let state = McpState::open_with_effective(
        &McpOpenOptions {
            backend: "postgres".into(),
            database_url: schema.url().into(),
            default_bank: BANK.into(),
            default_actor: Actor::Harness,
            kms_path: Some(keys.clone()),
            ..McpOpenOptions::default()
        },
        &json!({}),
    )
    .expect("open the Postgres state");
    lists_report_the_bank(&state);
    let _ = std::fs::remove_file(keys);
}

#[test]
fn an_agent_and_a_bad_page_bound_are_refused() {
    let state = state();
    for args in LISTS {
        let (code, out, err) = run(&state, "agent", &[args, &["-o", "json"]].concat());
        assert_eq!(code, ExitCode::from(EXIT_OPERATIONAL), "{args:?}: {out}");
        assert_eq!(json_of(&err)["code"], json!("forbidden"), "{args:?}: {err}");
        let (code, _, err) = run(&state, "harness", &[args, &["--limit", "x"]].concat());
        assert_eq!(code, ExitCode::from(EXIT_USAGE), "{args:?}: {err}");
    }
    let (code, _, err) = run(&state, "harness", &["subject-banks"]);
    assert_eq!(code, ExitCode::from(EXIT_USAGE), "{err}");
    assert!(err.contains("--subject-id"), "{err}");
}

/// `--limit 0` is a usage error, and a limit above the ceiling serves the
/// ceiling and says so.
fn follows_the_page_rule(args: &[&str]) {
    let state = state();
    let (code, out, err) = run(&state, "harness", &[args, &["--limit", "0"]].concat());
    assert_eq!(code, ExitCode::from(EXIT_USAGE), "{out}{err}");
    let over = [args, &["--limit", "500"]].concat();
    let page = json(&state, &over);
    assert_eq!(page["limit"], json!(200), "{page}");
    assert_eq!(page["requested_limit"], json!(500), "{page}");
    let text = ok(&state, &[&over[..], &["-o", "text"]].concat());
    assert!(text.contains("(limit 200, lowered from 500)"), "{text}");
}

#[test]
fn request_list_follows_the_page_rule() {
    follows_the_page_rule(LISTS[0]);
}

#[test]
fn erasure_list_follows_the_page_rule() {
    follows_the_page_rule(LISTS[1]);
}

#[test]
fn subject_list_follows_the_page_rule() {
    follows_the_page_rule(LISTS[2]);
}

#[test]
fn subject_banks_follows_the_page_rule() {
    follows_the_page_rule(LISTS[3]);
}

#[test]
fn a_row_without_categories_and_another_verb_have_their_own_text() {
    let page = json!({"erasures": [{"categories": []}], "total": 1, "offset": 0});
    let text = super::render_list("erasure-list", &page).expect("a list verb");
    assert!(text.ends_with("categories=none"), "{text}");
    assert_eq!(super::render_list("request-status", &page), None);
}
