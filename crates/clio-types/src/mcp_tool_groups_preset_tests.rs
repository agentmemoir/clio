// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for pinning each preset's groups and tool list to
//! the approved ones, written out here instead of being rebuilt from the same rows.
//!
//! ## Owns
//! - The approved groups and names of every preset, and the checker that rejects
//!   a drifted preset
//! - The minimal and read-only presets' exact tool lists, in catalog order
//! - The read-only preset holding no write tool
//! - The `all` preset's exact tool list, every approved row, in catalog order
//! - The graph tools' absence from every preset but `all`, and their place beside
//!   the minimal names in a custom selection
//! - The refusal of a name that no bound tool carries
//!
//! ## Does not own
//! - Group closure, name parsing, or custom selection (`mcp_tool_groups_tests`)
//! - The approved group rows (`mcp_tool_groups_contract_tests`)
//!
//! ## Boundary
//!
//! Changes to approved preset membership must update the literal lists here.
//! Changes to query behavior should not require changes here.
//!
//! Keep this module focused on the preset-to-catalog pin.

use super::contract_tests::approved_tools;
use super::{
    DEFAULT_PRESET, ToolGroup, ToolGroupError, ToolPreset, bound_names, custom, selection,
};
use crate::mcp_tools::BOUND_WRITE_TOOLS;
use std::collections::BTreeSet;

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

/// The read-only preset: the reading half of the minimal one, in catalog order.
const READ_ONLY_TOOLS: [&str; 6] = [
    "retrieve",
    "compose_context",
    "get",
    "persona_get",
    "task_get",
    "triple_query",
];

/// The `all` preset: every approved row, in catalog order.
const ALL_TOOLS: [&str; 92] = [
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
    "task_list",
    "failure_record",
    "failures_for_task",
    "failure_list",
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
    "sync_dead_letter_list",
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
    "subject_request_list",
    "erasure_list",
    "subject_list",
    "subject_banks",
    "erase_request",
];

const APPROVED_PRESETS: [(ToolPreset, &[ToolGroup]); 5] = [
    (ToolPreset::Minimal, &[]),
    (ToolPreset::ReadOnly, &[]),
    (
        ToolPreset::Coding,
        &[
            ToolGroup::Retrieval,
            ToolGroup::ItemRead,
            ToolGroup::Persona,
        ],
    ),
    (
        ToolPreset::Ops,
        &[
            ToolGroup::ItemRead,
            ToolGroup::Ops,
            ToolGroup::Hygiene,
            ToolGroup::Retention,
        ],
    ),
    (
        ToolPreset::All,
        &[
            ToolGroup::Retrieval,
            ToolGroup::ItemWrite,
            ToolGroup::ItemRead,
            ToolGroup::Persona,
            ToolGroup::Task,
            ToolGroup::Memtree,
            ToolGroup::Triple,
            ToolGroup::Belief,
            ToolGroup::Graph,
            ToolGroup::Hygiene,
            ToolGroup::Portability,
            ToolGroup::Ops,
            ToolGroup::Retention,
            ToolGroup::Config,
            ToolGroup::Ranking,
            ToolGroup::Sync,
            ToolGroup::Compliance,
        ],
    ),
];

/// The tool names each preset lists outside its groups, as approved.
const APPROVED_PRESET_NAMES: [(ToolPreset, &[&str]); 5] = [
    (ToolPreset::Minimal, &MINIMAL_TOOLS),
    (ToolPreset::ReadOnly, &READ_ONLY_TOOLS),
    (ToolPreset::Coding, &[]),
    (ToolPreset::Ops, &[]),
    (ToolPreset::All, &[]),
];

fn check_preset(
    preset: ToolPreset,
    declared: &[ToolGroup],
    resolved: &[ToolGroup],
) -> Result<(), String> {
    let (_, approved) = APPROVED_PRESETS
        .iter()
        .find(|(name, _)| *name == preset)
        .ok_or_else(|| format!("preset `{}` has no approved set", preset.as_str()))?;
    let observed: BTreeSet<ToolGroup> = declared.iter().copied().collect();
    if observed.len() != declared.len() {
        return Err(format!(
            "preset `{}` declares a duplicate group",
            preset.as_str()
        ));
    }
    let expected: BTreeSet<ToolGroup> = approved.iter().copied().collect();
    if observed != expected {
        return Err(format!(
            "preset `{}` declares {declared:?}, expected {approved:?}",
            preset.as_str()
        ));
    }
    let resolved_groups: BTreeSet<ToolGroup> = resolved.iter().copied().collect();
    if resolved_groups.len() != resolved.len() {
        return Err(format!(
            "preset `{}` resolves a duplicate group",
            preset.as_str()
        ));
    }
    let tools = approved_tools();
    let expected_tools: BTreeSet<&str> = tools
        .iter()
        .filter(|(_, group)| expected.contains(group))
        .map(|(name, _)| *name)
        .collect();
    let resolved_tools: BTreeSet<&str> = tools
        .iter()
        .filter(|(_, group)| resolved_groups.contains(group))
        .map(|(name, _)| *name)
        .collect();
    if resolved_tools != expected_tools {
        let missing: Vec<&str> = expected_tools
            .difference(&resolved_tools)
            .copied()
            .collect();
        let extra: Vec<&str> = resolved_tools
            .difference(&expected_tools)
            .copied()
            .collect();
        return Err(format!(
            "preset `{}` resolves tools missing {missing:?} extra {extra:?}",
            preset.as_str()
        ));
    }
    let (_, approved_names) = APPROVED_PRESET_NAMES
        .iter()
        .find(|(name, _)| *name == preset)
        .ok_or_else(|| format!("preset `{}` has no approved names", preset.as_str()))?;
    if preset.tool_names() != *approved_names {
        return Err(format!(
            "preset `{}` names {:?}, expected {approved_names:?}",
            preset.as_str(),
            preset.tool_names()
        ));
    }
    Ok(())
}

#[test]
fn the_minimal_preset_names_exactly_its_approved_rows() {
    assert_eq!(ToolPreset::Minimal.tools(), MINIMAL_TOOLS.to_vec());
    assert_eq!(DEFAULT_PRESET, ToolPreset::Minimal);
}

#[test]
fn the_read_only_preset_names_exactly_its_approved_rows() {
    assert_eq!(ToolPreset::ReadOnly.as_str(), "read-only");
    assert_eq!(ToolPreset::ReadOnly.tools(), READ_ONLY_TOOLS.to_vec());
}

#[test]
fn the_read_only_preset_lists_no_write_tool_and_nothing_minimal_leaves_out() {
    for name in ToolPreset::ReadOnly.tools() {
        assert!(
            !BOUND_WRITE_TOOLS.contains(&name),
            "`read-only` lists the write tool `{name}`"
        );
        assert!(
            MINIMAL_TOOLS.contains(&name),
            "`read-only` lists `{name}`, which `minimal` does not"
        );
    }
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
fn the_graph_tools_are_listed_by_no_preset_but_all() {
    for preset in ToolPreset::ALL {
        if preset == ToolPreset::All {
            continue;
        }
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

#[test]
fn presets_match_the_approved_fixture() {
    for (preset, _) in APPROVED_PRESETS {
        check_preset(preset, preset.groups(), &preset.resolve())
            .expect("the approved preset must pass");
    }
}

#[test]
fn preset_checker_rejects_an_extra_group() {
    let mut declared = ToolPreset::Coding.groups().to_vec();
    declared.push(ToolGroup::ItemWrite);
    let error = check_preset(ToolPreset::Coding, &declared, &ToolPreset::Coding.resolve())
        .expect_err("an extra preset group must fail");
    assert!(error.contains("coding"), "message was: {error}");
}
