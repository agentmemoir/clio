// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving what `clio erase` says about the rows of
//! a bank that name no subject, and how it passes the choice on.
//!
//! ## Owns
//! - The bank-wide effect in the dry run, with and without the flag
//! - `--allow-unknown-subject` as the `allow_unknown_subject` argument
//!
//! ## Does not own
//! - The other text of the dry run and the confirm gate (`cli_write_portability_tests`)
//! - What an erasure does with the choice (`clio-compliance`)
//!
//! ## Boundary
//!
//! Tests here break when the preview no longer names an effect of the erasure.
//!
//! Test-only. Never compiled into production builds.

use super::PortabilityWriteGroup;
use crate::cli_read_test_support::tokens;
use crate::cli_write_group::{WriteCall, WriteGroup};
use serde_json::{Value, json};

const ERASE: [&str; 6] = ["--subject", "s", "--basis", "B", "--request", "R"];

fn build(more: &[&str]) -> WriteCall {
    let group = PortabilityWriteGroup;
    let args = [&ERASE[..], more].concat();
    let parsed = crate::cli_args::parse(&group.spec("erase"), tokens(&args)).expect("parse");
    group.build("erase", &parsed).expect("build")
}

#[test]
fn the_dry_run_names_the_bank_wide_effect_and_the_flag() {
    let bank_wide = "remove every persona and attribute row of the bank, whoever they describe";
    let cases: [(&[&str], &str); 2] = [
        (
            &["--dry-run"],
            "those rows stay unless --allow-unknown-subject is set",
        ),
        (
            &["--dry-run", "--allow-unknown-subject"],
            "--allow-unknown-subject is set, so those rows are removed too",
        ),
    ];
    for (more, unknown) in cases {
        let WriteCall::Preview { payload, text } = build(more) else {
            panic!("a dry run builds a preview");
        };
        assert_eq!(payload["bank_wide_effect"], json!(bank_wide), "{payload}");
        assert_eq!(payload["unknown_subject_effect"], json!(unknown));
        assert!(
            text.contains(&format!("bank-wide effect: {bank_wide}\n")),
            "{text}"
        );
        let line = format!("subject id that owns nothing in the bank: {unknown}\n");
        assert!(text.contains(&line), "{text}");
    }
}

#[test]
fn a_confirmed_erasure_passes_the_flag_only_when_it_is_set() {
    for (more, passed) in [
        (&["--confirm"][..], Value::Null),
        (&["--confirm", "--allow-unknown-subject"], json!(true)),
    ] {
        let WriteCall::Tool { tool, args } = build(more) else {
            panic!("a confirmed erasure builds a tool call");
        };
        assert_eq!(tool, "erase_request");
        assert_eq!(args["allow_unknown_subject"], passed, "{args}");
    }
}
