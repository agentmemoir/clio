// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests `clio sync dead-letter list` end to end at the CLI level,
//! on SQLite and Postgres.
//!
//! ## Owns
//! - The verb's JSON and text output, its page flags, and its usage errors
//!
//! ## Does not own
//! - The read and its order (`dead_letter_page_tests` of `clio-store`)
//! - The bank grant, which the CLI does not carry (`sync_dead_letters_tests` of
//!   `clio-mcp`)
//!
//! ## Boundary
//!
//! Tests here break when the verb's flags, call, or text view change.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::cli_read_test_support::state;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_store::{DeadLetterStatus, ScopedSchema, SyncDeadLetterRow, lock_pg_test};

const BANK: &str = "dead-letter-bank";

/// Run one `sync` verb on a single-host deployment with nothing configured.
fn run_sync(state: &Arc<McpState>, args: &[&str]) -> (ExitCode, String, String) {
    let env = |_key: &str| -> Option<String> { None };
    let (mut out, mut err, mut input) = (Vec::new(), Vec::new(), std::io::empty());
    let code = run(
        &mut CliIo {
            out: &mut out,
            err: &mut err,
            stdin: &mut input,
            is_tty: false,
            no_color: true,
            env: &env,
        },
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        true,
        Some(state),
        Some(&crate::sigpipe::Serving::for_test()),
    );
    let text = |bytes| String::from_utf8(bytes).expect("utf8");
    (code, text(out), text(err))
}

fn list(state: &Arc<McpState>, flags: &[&str]) -> String {
    let args = [&["dead-letter", "list", "--banks", BANK], flags].concat();
    let (code, out, err) = run_sync(state, &args);
    assert_eq!(code, ExitCode::from(EXIT_OK), "{args:?}: {out}{err}");
    out
}

fn set_aside(state: &McpState, id: &str, first_seen: &str) {
    state
        .sync
        .dead_letter_open(&SyncDeadLetterRow {
            sync_mutation_id: id.into(),
            bank_id: BANK.into(),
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

fn lists_oldest_first_without_content(state: &Arc<McpState>) {
    set_aside(state, "m-late", "2026-01-02T00:00:00Z");
    set_aside(state, "m-early", "2026-01-01T00:00:00Z");

    let out = list(state, &["-o", "json"]);
    assert!(!out.contains("secret"), "{out}");
    let payload: Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(
        payload["dead_letters"],
        json!([
            {"sync_mutation_id": "m-early", "bank_id": BANK,
             "reason_code": "erased_subject", "first_seen": "2026-01-01T00:00:00Z"},
            {"sync_mutation_id": "m-late", "bank_id": BANK,
             "reason_code": "erased_subject", "first_seen": "2026-01-02T00:00:00Z"}
        ])
    );
    assert_eq!(
        (&payload["total"], &payload["limit"], &payload["offset"]),
        (&json!(2), &json!(50), &json!(0))
    );
    assert_eq!(
        list(state, &["--limit", "1", "--offset", "1", "-o", "text"]).trim(),
        format!(
            "dead_letters: 1 of 2 (offset 1)\n  m-late bank={BANK} reason_code=erased_subject first_seen=2026-01-02T00:00:00Z"
        )
    );
}

#[test]
fn sqlite_dead_letter_list_is_oldest_first_without_content() {
    lists_oldest_first_without_content(&state());
}

#[test]
fn postgres_dead_letter_list_is_oldest_first_without_content() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the dead-letter list verb") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let keys =
        std::env::temp_dir().join(format!("clio-dead-letter-verb-keys-{}", std::process::id()));
    let state = McpState::open_with_effective(
        &McpOpenOptions {
            backend: "postgres".into(),
            database_url: schema.url().into(),
            kms_path: Some(keys.clone()),
            ..McpOpenOptions::default()
        },
        &json!({}),
    )
    .expect("open the PostgreSQL state");
    lists_oldest_first_without_content(&state);
    let _ = std::fs::remove_file(keys);
}

#[test]
fn dead_letter_list_follows_the_page_limit_contract() {
    let state = state();
    set_aside(&state, "m-one", "2026-01-01T00:00:00Z");

    let (code, out, err) = run_sync(&state, &["dead-letter", "list", "--limit", "0"]);
    assert_eq!(code, ExitCode::from(2), "{out}{err}");
    assert!(err.contains("positive page size"), "{err}");

    let out = list(&state, &["--limit", "500", "-o", "json"]);
    let payload: Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(
        (&payload["limit"], &payload["requested_limit"]),
        (&json!(200), &json!(500)),
        "{out}"
    );
    let text = list(&state, &["--limit", "500", "-o", "text"]);
    assert!(
        text.starts_with("dead_letters: 1 of 1 (offset 0) (limit 200, lowered from 500)\n"),
        "{text}"
    );
}

#[test]
fn the_group_needs_its_leaf_and_refuses_a_bad_page_bound() {
    let state = state();
    for args in [
        &["dead-letter"][..],
        &["dead-letter", "skip"],
        &["dead-letter", "list", "--limit", "x"],
        &["dead-letter", "list", "extra"],
    ] {
        let (code, out, err) = run_sync(&state, args);
        assert_eq!(code, ExitCode::from(2), "{args:?}: {out}{err}");
    }
    let (code, out, err) = run_sync(&state, &["dead-letter", "--help"]);
    assert_eq!(code, ExitCode::from(EXIT_OK), "{err}");
    assert!(
        out.contains("clio sync dead-letter list   -> sync_dead_letter_list"),
        "{out}"
    );
    let (code, out, err) = run_sync(&state, &["dead-letter", "list", "--help"]);
    assert_eq!(code, ExitCode::from(EXIT_OK), "{err}");
    assert!(out.contains("usage: clio sync dead-letter list"), "{out}");
}
