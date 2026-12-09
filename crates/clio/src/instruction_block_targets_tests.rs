// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the instruction file resolution: each documented path,
//! the config root overrides, the Antigravity limit, the Codex override file,
//! and the harnesses with no instruction file.
//!
//! ## Owns
//! - Assertions over the resolved `InstructionFile` for each harness name
//!
//! ## Does not own
//! - The block text or its write (`instruction_block_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::instruction_block_test_support::Home;
use std::path::{Path, PathBuf};

fn env_at(home: &Path) -> DirectWriteEnv {
    DirectWriteEnv::with(OsLayout::Linux, home.to_path_buf(), None, None, None)
}

#[test]
fn claude_file_is_claude_md_under_the_claude_folder() {
    let home = PathBuf::from("/clio-test-home");
    let file = instruction_file("claude", &env_at(&home))
        .expect("resolves")
        .expect("claude has an instruction file");
    assert_eq!(
        file,
        InstructionFile {
            path: home.join(".claude/CLAUDE.md"),
            limit: None,
            override_file: None,
        }
    );
}

#[test]
fn codex_file_is_agents_md_under_the_codex_home() {
    let home = PathBuf::from("/clio-test-home");
    let env = env_at(&home).with_codex_home(home.join("custom-codex"));
    let file = instruction_file("codex", &env)
        .expect("resolves")
        .expect("codex has an instruction file");
    assert_eq!(file.path, home.join("custom-codex/AGENTS.md"));
}

#[test]
fn opencode_file_uses_an_absolute_xdg_config_home_and_falls_back_to_dot_config() {
    let home = PathBuf::from("/clio-test-home");
    let xdg = DirectWriteEnv::with(
        OsLayout::Linux,
        home.clone(),
        Some(PathBuf::from("/xdg")),
        None,
        None,
    );
    let file = instruction_file("opencode", &xdg)
        .expect("resolves")
        .expect("opencode has an instruction file");
    assert_eq!(file.path, PathBuf::from("/xdg/opencode/AGENTS.md"));

    let relative = DirectWriteEnv::with(
        OsLayout::Linux,
        home.clone(),
        Some(PathBuf::from("relative-xdg")),
        None,
        None,
    );
    let file = instruction_file("opencode", &relative)
        .expect("resolves")
        .expect("opencode has an instruction file");
    assert_eq!(
        file.path,
        home.join(".config/opencode/AGENTS.md"),
        "a relative XDG_CONFIG_HOME is ignored, as the MCP registration ignores it"
    );
}

#[test]
fn antigravity_file_is_gemini_md_with_the_24000_byte_limit() {
    let home = PathBuf::from("/clio-test-home");
    let file = instruction_file("antigravity", &env_at(&home))
        .expect("resolves")
        .expect("antigravity has an instruction file");
    assert_eq!(file.path, home.join(".gemini/GEMINI.md"));
    assert_eq!(file.limit, Some(24_000));
    assert_eq!(ANTIGRAVITY_LIMIT, 24_000);
}

#[test]
fn only_antigravity_has_a_size_limit() {
    let home = PathBuf::from("/clio-test-home");
    for name in ["claude", "codex", "opencode"] {
        let file = instruction_file(name, &env_at(&home))
            .expect("resolves")
            .expect("has an instruction file");
        assert_eq!(file.limit, None, "{name} has no size limit");
    }
}

#[test]
fn harnesses_without_a_documented_instruction_file_resolve_to_none() {
    let home = PathBuf::from("/clio-test-home");
    for name in ["cursor", "github copilot", "hermes", "not-a-harness"] {
        assert_eq!(
            instruction_file(name, &env_at(&home)).expect("resolves"),
            None,
            "{name}"
        );
    }
}

#[test]
fn a_non_empty_codex_override_file_is_reported() {
    let home = Home::new("targets-override");
    home.write(".codex/AGENTS.override.md", "Override.\n");
    let file = instruction_file("codex", &home.env())
        .expect("resolves")
        .expect("codex has an instruction file");
    assert_eq!(
        file.override_file,
        Some(home.root.join(".codex/AGENTS.override.md"))
    );
}

#[test]
fn an_empty_codex_override_file_is_not_reported() {
    let home = Home::new("targets-empty-override");
    home.write(".codex/AGENTS.override.md", "");
    let file = instruction_file("codex", &home.env())
        .expect("resolves")
        .expect("codex has an instruction file");
    assert_eq!(file.override_file, None);
}

#[test]
fn a_missing_home_is_a_typed_error_for_a_harness_with_a_file() {
    let env = env_at(Path::new(""));
    let error = instruction_file("claude", &env).expect_err("no home");
    assert!(
        matches!(error, InstructionBlockError::NoDirectory { ref harness } if harness == "claude"),
        "{error:?}"
    );
}
