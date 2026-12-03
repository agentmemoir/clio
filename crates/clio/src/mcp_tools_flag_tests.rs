// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests that pin the `--tools` flag's
//! decoding: each preset name, the `custom:` form and its dependency closure,
//! and every value the flag refuses.
//!
//! ## Owns
//! - The groups and names each accepted preset and `custom:` value yields,
//!   written out
//! - The usage refusal for an unknown preset, an unknown group, `all` inside
//!   `custom:`, an empty value, and a bare `custom:`
//! - The absent flag leaving the configured setting to decide
//! - A selected name that no bound tool carries stopping the open
//!
//! ## Does not own
//! - Group membership and the presets themselves (see the `clio-types` tests)
//! - Rendering the refusal, or serving a store (`mcp_cli_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the flag's values.

use super::{HELP_BLOCK, Selection, groups, open_state_with_runtime, selection};
use clio_types::ToolGroup::{
    self, Graph, Hygiene, ItemRead, ItemWrite, Ops, Persona, Retention, Retrieval, Sync,
};
use clio_types::{ToolGroup as Group, ToolPreset};
use std::process::ExitCode;

/// The tools the minimal preset names, in catalog order.
const MINIMAL: &[&str] = &[
    "retrieve",
    "compose_context",
    "store",
    "update",
    "get",
    "persona_get",
    "task_upsert",
    "task_get",
    "triple_add",
    "triple_query",
];

/// The tools the read-only preset names, in catalog order.
const READ_ONLY: &[&str] = &[
    "retrieve",
    "compose_context",
    "get",
    "persona_get",
    "task_get",
    "triple_query",
];

/// A usage refusal: exit 2, never an open failure.
fn refused(value: &str) -> crate::cli_error::CliError {
    groups(value).expect_err("the value names no set this build can build")
}

/// The message and the hint of a refusal, joined so one assertion covers both.
fn refusal_text(value: &str) -> String {
    let error = refused(value);
    assert_eq!(
        error.exit_code(),
        ExitCode::from(2),
        "`{value}` must be a usage error"
    );
    let hint = error.hint().unwrap_or_default();
    format!("{} {hint}", error.message())
}

#[test]
fn each_preset_value_yields_that_presets_groups_and_names() {
    let none: &[&str] = &[];
    assert_eq!(groups("minimal").expect("a preset"), (vec![], MINIMAL));
    assert_eq!(groups("read-only").expect("a preset"), (vec![], READ_ONLY));
    assert_eq!(
        groups("coding").expect("a preset"),
        (vec![Retrieval, ItemRead, Persona], none)
    );
    assert_eq!(
        groups("ops").expect("a preset"),
        (vec![ItemRead, Hygiene, Ops, Retention], none)
    );
    assert_eq!(
        groups("all").expect("a preset"),
        (ToolGroup::ALL.to_vec(), none)
    );
}

#[test]
fn a_preset_value_matches_its_own_resolution() {
    for preset in ToolPreset::ALL {
        assert_eq!(
            groups(preset.as_str()).expect("a preset name"),
            (preset.resolve(), preset.tool_names()),
            "`{}` resolves through the shared preset derivation",
            preset.as_str()
        );
    }
}

#[test]
fn a_custom_value_yields_the_minimal_names_plus_the_listed_groups() {
    assert_eq!(
        groups("custom:ops").expect("a group list"),
        (vec![ItemRead, Ops], MINIMAL),
        "the minimal names stay, and `ops` brings the read group it requires"
    );
    assert_eq!(
        groups("custom:graph").expect("a group list"),
        (vec![Graph], MINIMAL)
    );
}

#[test]
fn a_custom_value_adds_what_the_listed_groups_require() {
    // `sync` requires item-read and item-write, and item-write requires
    // item-read again: the closure carries both.
    assert_eq!(
        groups("custom:sync").expect("a group list"),
        (vec![ItemWrite, ItemRead, Sync], MINIMAL)
    );
}

#[test]
fn a_custom_value_ignores_the_space_around_a_group_name() {
    assert_eq!(
        groups("custom: ops , hygiene ").expect("a group list"),
        groups("custom:ops,hygiene").expect("a group list")
    );
}

#[test]
fn an_unknown_preset_is_refused_naming_the_value_and_the_presets() {
    let text = refusal_text("mnimal");
    assert!(text.contains("mnimal"), "{text}");
    for preset in ToolPreset::ALL.map(ToolPreset::as_str) {
        assert!(text.contains(preset), "`{preset}` is not offered: {text}");
    }
}

#[test]
fn an_unknown_group_is_refused_naming_the_value_and_the_group() {
    let text = refusal_text("custom:ops,bogus");
    assert!(text.contains("custom:ops,bogus"), "{text}");
    assert!(text.contains("bogus"), "{text}");
    for group in Group::ALL.map(Group::as_str) {
        assert!(text.contains(group), "`{group}` is not offered: {text}");
    }
}

#[test]
fn all_is_a_preset_and_is_refused_as_a_group() {
    let text = refusal_text("custom:all");
    assert!(text.contains("unknown tool group `all`"), "{text}");
}

#[test]
fn an_empty_value_is_refused_naming_it() {
    let text = refusal_text("");
    assert!(text.contains("--tools ``"), "{text}");
}

#[test]
fn a_bare_custom_prefix_is_refused() {
    let text = refusal_text("custom:");
    assert!(text.contains("custom:"), "{text}");
    assert!(text.contains("names no tool group"), "{text}");
}

#[test]
fn a_trailing_comma_is_refused_rather_than_ignored() {
    let text = refusal_text("custom:ops,");
    assert!(text.contains("names no tool group"), "{text}");
}

#[test]
fn no_flag_leaves_the_configured_setting_to_decide() {
    assert_eq!(
        selection(&crate::cli_flags_test_support::flags_of(&[])).expect("no selection"),
        None
    );
    assert_eq!(
        selection(&crate::cli_flags_test_support::flags_of(&[
            "--tools", "coding"
        ]))
        .expect("a preset"),
        Some((vec![Retrieval, ItemRead, Persona], &[][..]))
    );
}

#[test]
fn the_help_block_states_the_accepted_values_and_the_default() {
    for value in [
        "--tools",
        "minimal",
        "read-only",
        "coding",
        "ops",
        "all",
        "custom:",
    ] {
        assert!(HELP_BLOCK.contains(value), "`{value}` is missing");
    }
    assert!(HELP_BLOCK.contains("mcp.tool_profile"), "{}", HELP_BLOCK);
    assert!(HELP_BLOCK.contains("`minimal` preset"), "{}", HELP_BLOCK);
}

#[test]
fn a_selected_name_no_tool_carries_stops_the_open() {
    let opts = clio_mcp::runtime::McpOpenOptions::default();
    let runtime = clio_config::Runtime::with_env(&|_: &str| None);
    let unbound: Selection = (Vec::new(), &["not_a_tool"]);
    let Err(error) = open_state_with_runtime(&opts, runtime, Some(&unbound), None) else {
        panic!("an unbound name opens no state");
    };
    assert_eq!(error.message, "unknown tool `not_a_tool`");
}
