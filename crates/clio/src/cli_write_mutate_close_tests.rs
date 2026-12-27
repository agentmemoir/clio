// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `clio invalidate` leaves a fact's stated end alone, as
//! `clio recall` on the valid axis shows it.
//!
//! ## Owns
//! - The command-line reproduction of a close after a stated end
//!
//! ## Does not own
//! - The closers on each backend (see `clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_test_support::{call, json_of, run_state, state};
use crate::cli_write_test_support::run_write_state;
use serde_json::{Value, json};
use std::process::ExitCode;

#[test]
fn invalidate_keeps_a_stated_end() {
    let s = state();
    let (code, out, err) = run_write_state(
        "triple add",
        &[
            "tooldemo",
            "stored_in",
            "valueone",
            "--valid-from",
            "2026-01-01T00:00:00Z",
            "--valid-until",
            "2026-05-12T00:00:00Z",
            "--bank",
            "demo",
        ],
        &s,
        false,
    );
    assert_eq!(code, ExitCode::SUCCESS, "{out}{err}");
    let edges = call(
        &s,
        "triple_query",
        json!({"bank": "demo", "as_of": "2026-03-15T00:00:00Z"}),
    );
    let item = edges["triples"][0]["item_id"].as_str().expect("item id");

    let (code, out, err) = run_write_state("invalidate", &[item, "--bank", "demo"], &s, false);
    assert_eq!(code, ExitCode::SUCCESS, "{out}{err}");

    let recalled = |as_of: &str| -> Value {
        let args = [
            "valueone",
            "--bank",
            "demo",
            "--as-of",
            as_of,
            "--time-axis",
            "valid",
        ];
        let (code, out, err) = run_state("recall", &args, &s, false);
        assert_eq!(code, ExitCode::SUCCESS, "{out}{err}");
        json_of(&out)["hits"].clone()
    };
    assert_eq!(recalled("2026-03-15T00:00:00Z")[0]["item_id"], json!(item));
    assert_eq!(recalled("2026-06-01T00:00:00Z"), json!([]));
}
