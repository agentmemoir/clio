// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for pinning each preset's tool list to the approved
//! catalog names, written out here instead of being rebuilt from the same rows.
//!
//! ## Owns
//! - The minimal preset's exact tool list, in catalog order
//! - The `all` preset's exact tool list, every approved row, in catalog order
//! - The graph tools' absence from the `minimal`, `coding`, and `ops` presets,
//!   and their place beside the minimal names in a custom selection
//! - The refusal of a name that no bound tool carries
//!
//! ## Does not own
//! - Group closure, name parsing, or custom selection (`mcp_tool_groups_tests`)
//! - The approved group rows and preset fixtures (`mcp_tool_groups_contract_tests`)
//!
//! ## Boundary
//!
//! Changes to approved preset membership must update the literal lists here.
//! Changes to query behavior should not require changes here.
//!
//! Keep this module focused on the preset-to-catalog pin.

use super::{DEFAULT_PRESET, ToolGroupError, ToolPreset, bound_names, custom, selection};

/// The minimal preset: its ten named tools, in catalog order.
const MINIMAL_TOOLS: [&str; 10] = [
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

/// The `all` preset: every approved row, in catalog order.
const ALL_TOOLS: [&str; 86] = [
    "intent_gate",
    "retrieve",
    "compose_context",
    "associations",
    "admit_preview",
    "admit_preview_batch",
    "store",
    "update",
    "invalidate",
    "discard",
    "correct",
    "batch",
    "validate",
    "canonical_put",
    "shared_store",
    "shared_discard",
    "scratchpad_write",
    "scratchpad_clear",
    "get",
    "get_snapshot",
    "get_gist",
    "inspect",
    "audit_trail",
    "summarize",
    "consolidate",
    "maintenance_status",
    "canonical_get",
    "shared_retrieve",
    "scratchpad_read",
    "persona_get",
    "persona_put_stable",
    "persona_observe_preference",
    "task_upsert",
    "task_get",
    "task_history",
    "failure_record",
    "failures_for_task",
    "memtree_query",
    "memtree_get",
    "temporal_history",
    "triple_add",
    "triple_query",
    "triple_end",
    "belief_observe",
    "belief_history",
    "graph_link",
    "graph_query",
    "hygiene_audit",
    "hygiene_clean",
    "hygiene_log_list",
    "export",
    "import",
    "import_provider",
    "review_export",
    "diagnose",
    "verify",
    "doctor",
    "repair",
    "reindex",
    "stats",
    "retention_profile_get",
    "retention_profile_set",
    "config_get",
    "config_set",
    "config_profiles",
    "config_profile_apply",
    "ranking_env_get",
    "ranking_env_set",
    "sync_push",
    "sync_pull",
    "sync_serve",
    "sync_ack_skip",
    "sync_status",
    "sync_key_status",
    "subject_request_start",
    "subject_request_status",
    "subject_request_retry",
    "subject_request_copy",
    "subject_request_exception",
    "subject_request_events",
    "subject_request_path_complete",
    "subject_request_close",
    "subject_request_peer_status",
    "subject_request_peer_retry",
    "subject_request_peer_disposition",
    "erase_request",
];

#[test]
fn the_minimal_preset_names_exactly_its_approved_rows() {
    assert_eq!(ToolPreset::Minimal.tools(), MINIMAL_TOOLS.to_vec());
    assert_eq!(DEFAULT_PRESET, ToolPreset::Minimal);
}

#[test]
fn custom_graph_lists_the_minimal_names_and_the_graph_tools() {
    let groups = custom(&["graph"]).expect("graph is a group");
    let tools = selection(&groups, ToolPreset::Minimal.tool_names());
    let mut expected = MINIMAL_TOOLS.to_vec();
    expected.extend(["graph_link", "graph_query"]);
    assert_eq!(tools, expected);
}

#[test]
fn a_name_that_no_bound_tool_carries_is_refused_as_unknown_tool() {
    assert_eq!(bound_names(&MINIMAL_TOOLS), Ok(MINIMAL_TOOLS.to_vec()));
    let error = bound_names(&["store", "no_such_tool"]).expect_err("an unbound name must fail");
    assert_eq!(
        error,
        ToolGroupError::UnknownTool {
            name: "no_such_tool".to_string()
        }
    );
    assert_eq!(error.to_string(), "unknown tool `no_such_tool`");
}

#[test]
fn the_all_preset_names_every_approved_row() {
    assert_eq!(ToolPreset::All.tools(), ALL_TOOLS.to_vec());
}

#[test]
fn a_wider_preset_is_a_superset_of_the_minimal_one() {
    let all = ToolPreset::All.tools();
    for name in MINIMAL_TOOLS {
        assert!(
            all.contains(&name),
            "`all` dropped the minimal tool `{name}`"
        );
    }
}

#[test]
fn the_graph_tools_are_not_listed_by_the_minimal_coding_or_ops_presets() {
    for preset in [ToolPreset::Minimal, ToolPreset::Coding, ToolPreset::Ops] {
        let tools = preset.tools();
        for name in ["graph_link", "graph_query"] {
            assert!(
                !tools.contains(&name),
                "`{}` lists the graph tool `{name}`",
                preset.as_str()
            );
        }
    }
}
