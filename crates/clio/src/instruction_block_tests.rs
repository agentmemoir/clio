// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the instruction block step: the block landing in each
//! harness's file under a temporary home, its idempotent second install, the
//! uninstall that restores the original bytes, user text kept, broken markers
//! refused, the Antigravity size limit, and the Codex override notice.
//!
//! ## Owns
//! - Per-harness assertions over the step's output line and the file bytes
//!
//! ## Does not own
//! - The temporary home guard (`instruction_block_test_support`)
//! - The marker bytes (`managed_block`) and the file resolution
//!   (`instruction_block_targets`), which have their own tests
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::agent_harness::{HarnessRecord, resolve};
use crate::agent_harness_targets::DirectWriteEnv;
use crate::install_cli_decide::Verb;
use crate::instruction_block_targets::ANTIGRAVITY_LIMIT;
use crate::instruction_block_test_support::Home;
use crate::managed_block::ManagedBlockError;
use std::fs;
use std::path::PathBuf;

fn run(
    verb: Verb,
    name: &str,
    env: &DirectWriteEnv,
) -> Result<Option<String>, InstructionBlockError> {
    let record: &HarnessRecord = resolve(name).expect("a known harness");
    step(verb, record, env)
}

fn install_in(home: &Home, name: &str) -> Result<Option<String>, InstructionBlockError> {
    run(Verb::Install, name, &home.env())
}

/// The bytes a block written to a missing file holds.
fn block_text() -> String {
    let mut text = format!("<!-- clio:begin {BLOCK_ID} -->\n");
    for line in BLOCK_BODY.lines() {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str("<!-- clio:end clio-memory -->\n");
    text
}

#[test]
fn claude_block_is_written_to_claude_md_under_the_home() {
    let home = Home::new("claude");
    let line = install_in(&home, "claude")
        .expect("install works")
        .expect("claude has an instruction file");
    assert_eq!(
        line,
        format!(
            "instruction block created: {}",
            home.root.join(".claude/CLAUDE.md").display()
        )
    );
    assert_eq!(home.read(".claude/CLAUDE.md"), block_text());
}

#[test]
fn claude_config_dir_moves_the_claude_block() {
    let home = Home::new("claude-config");
    let config = home.root.join("config");
    let env = home.env().with_claude_config_dir(config.clone());
    run(Verb::Install, "claude", &env).expect("install works");
    assert_eq!(
        fs::read_to_string(config.join("CLAUDE.md")).expect("block file under the config dir"),
        block_text()
    );
    assert!(!home.root.join(".claude").exists());
}

#[test]
fn codex_block_is_written_to_codex_agents_md() {
    let home = Home::new("codex");
    install_in(&home, "codex").expect("install works");
    assert_eq!(home.read(".codex/AGENTS.md"), block_text());
}

#[test]
fn codex_home_moves_the_codex_block() {
    let home = Home::new("codex-home");
    let codex = home.root.join("codex-home");
    let env = home.env().with_codex_home(codex.clone());
    run(Verb::Install, "codex", &env).expect("install works");
    assert_eq!(
        fs::read_to_string(codex.join("AGENTS.md")).expect("block file under CODEX_HOME"),
        block_text()
    );
    assert!(!home.root.join(".codex").exists());
}

#[test]
fn opencode_block_is_written_under_the_home_config_folder() {
    let home = Home::new("opencode");
    install_in(&home, "opencode").expect("install works");
    assert_eq!(home.read(".config/opencode/AGENTS.md"), block_text());
}

#[test]
fn opencode_block_follows_an_absolute_xdg_config_home() {
    let home = Home::new("opencode-xdg");
    let xdg = home.root.join("xdg");
    let env = DirectWriteEnv::with(
        crate::agent_harness_targets::OsLayout::Linux,
        home.root.clone(),
        Some(xdg.clone()),
        None,
        None,
    );
    run(Verb::Install, "opencode", &env).expect("install works");
    assert_eq!(
        fs::read_to_string(xdg.join("opencode/AGENTS.md")).expect("block file under XDG"),
        block_text()
    );
    assert!(!home.root.join(".config").exists());
}

#[test]
fn antigravity_block_is_written_to_gemini_md() {
    let home = Home::new("antigravity");
    install_in(&home, "antigravity").expect("install works");
    assert_eq!(home.read(".gemini/GEMINI.md"), block_text());
}

#[test]
fn harnesses_without_a_documented_instruction_file_write_nothing() {
    let home = Home::new("no-file");
    for name in ["cursor", "github copilot", "hermes"] {
        assert_eq!(
            install_in(&home, name).expect("no error for a harness without a file"),
            None,
            "{name} has no instruction file"
        );
    }
    assert!(
        fs::read_dir(&home.root).expect("home").next().is_none(),
        "no instruction file was written"
    );
}

#[test]
fn second_install_leaves_the_file_byte_identical() {
    let home = Home::new("second");
    install_in(&home, "claude").expect("first install");
    let first = home.read(".claude/CLAUDE.md");
    let line = install_in(&home, "claude")
        .expect("second install")
        .expect("claude has an instruction file");
    assert!(line.starts_with("instruction block unchanged: "), "{line}");
    assert_eq!(home.read(".claude/CLAUDE.md"), first);
}

#[test]
fn an_older_block_body_is_updated_in_place() {
    let home = Home::new("updated");
    home.write(
        ".claude/CLAUDE.md",
        &format!("<!-- clio:begin {BLOCK_ID} -->\nold text\n<!-- clio:end {BLOCK_ID} -->\n"),
    );
    let line = install_in(&home, "claude")
        .expect("install works")
        .expect("claude has an instruction file");
    assert!(line.starts_with("instruction block updated: "), "{line}");
    assert_eq!(home.read(".claude/CLAUDE.md"), block_text());
}

#[test]
fn uninstall_restores_the_original_bytes() {
    let home = Home::new("restore");
    let original = "# My notes\n\nKeep me.\n";
    home.write(".claude/CLAUDE.md", original);
    install_in(&home, "claude").expect("install works");
    let line = run(Verb::Uninstall, "claude", &home.env())
        .expect("uninstall works")
        .expect("claude has an instruction file");
    assert!(line.starts_with("instruction block removed: "), "{line}");
    assert_eq!(home.read(".claude/CLAUDE.md"), original);
}

#[test]
fn uninstall_without_a_block_reports_not_present_and_writes_nothing() {
    let home = Home::new("absent");
    let line = run(Verb::Uninstall, "antigravity", &home.env())
        .expect("no error")
        .expect("antigravity has an instruction file");
    assert!(
        line.starts_with("instruction block not present: "),
        "{line}"
    );
    assert!(!home.root.join(".gemini").exists());
}

#[test]
fn install_keeps_user_text_outside_the_block_byte_identical() {
    let home = Home::new("user-text");
    let original = "# My notes\n\nKeep me.\n";
    home.write(".claude/CLAUDE.md", original);
    install_in(&home, "claude").expect("install works");
    let text = home.read(".claude/CLAUDE.md");
    assert!(
        text.starts_with(original),
        "the user text must stay before the block"
    );
    assert!(text.ends_with(&block_text()));
}

#[test]
fn broken_markers_are_refused_and_the_file_is_untouched() {
    let home = Home::new("broken");
    let broken = format!("<!-- clio:begin {BLOCK_ID} -->\nold\n");
    home.write(".claude/CLAUDE.md", &broken);
    let error = install_in(&home, "claude").expect_err("broken markers must fail");
    assert!(
        matches!(
            error,
            InstructionBlockError::Block(ManagedBlockError::BeginWithoutEnd { .. })
        ),
        "{error:?}"
    );
    assert_eq!(home.read(".claude/CLAUDE.md"), broken);
}

#[test]
fn antigravity_writes_a_file_that_lands_exactly_on_the_limit() {
    let home = Home::new("limit-exact");
    let limit = usize::try_from(ANTIGRAVITY_LIMIT).expect("the limit fits in usize");
    let user_len = limit - 1 - block_text().len();
    home.write(
        ".gemini/GEMINI.md",
        &format!("{}\n", "a".repeat(user_len - 1)),
    );
    install_in(&home, "antigravity").expect("a file at the limit is written");
    assert_eq!(
        fs::metadata(home.root.join(".gemini/GEMINI.md"))
            .expect("file")
            .len(),
        ANTIGRAVITY_LIMIT
    );
}

#[test]
fn antigravity_refuses_a_file_one_byte_over_the_limit_and_leaves_it_unchanged() {
    let home = Home::new("limit-over");
    let limit = usize::try_from(ANTIGRAVITY_LIMIT).expect("the limit fits in usize");
    let user_len = limit - block_text().len();
    home.write(
        ".gemini/GEMINI.md",
        &format!("{}\n", "a".repeat(user_len - 1)),
    );
    let original = home.read(".gemini/GEMINI.md");
    let error = install_in(&home, "antigravity").expect_err("over the limit must be refused");
    assert!(
        matches!(
            error,
            InstructionBlockError::TooLarge { bytes, limit, .. }
                if bytes == ANTIGRAVITY_LIMIT + 1 && limit == ANTIGRAVITY_LIMIT
        ),
        "{error:?}"
    );
    assert_eq!(home.read(".gemini/GEMINI.md"), original);
}

/// Links planted under TMPDIR, removed when the test ends.
struct PlantedLinks(Vec<PathBuf>);

impl Drop for PlantedLinks {
    fn drop(&mut self) {
        for link in &self.0 {
            let _ = fs::remove_file(link);
        }
    }
}

#[test]
fn antigravity_size_check_writes_nothing_through_planted_scratch_links() {
    let home = Home::new("scratch-link");
    let victim = home.root.join("victim");
    fs::create_dir_all(&victim).expect("victim folder");
    // Links at the scratch names an earlier size check used under TMPDIR,
    // removed again when the guard drops, also when an assertion fails.
    let planted = PlantedLinks(
        (0..256)
            .map(|seq| {
                std::env::temp_dir().join(format!(
                    "clio-instruction-block-plan-{}-{seq}",
                    std::process::id()
                ))
            })
            .collect(),
    );
    for link in &planted.0 {
        let _ = fs::remove_file(link);
        std::os::unix::fs::symlink(&victim, link).expect("a link can be planted");
    }
    install_in(&home, "antigravity").expect("install works");
    assert!(
        fs::read_dir(&victim)
            .expect("victim folder")
            .next()
            .is_none(),
        "the size check wrote through a planted link"
    );
    assert_eq!(home.read(".gemini/GEMINI.md"), block_text());
}

#[test]
fn codex_override_file_adds_a_warning_and_the_block_still_goes_to_agents_md() {
    let home = Home::new("override");
    home.write(".codex/AGENTS.override.md", "Override rules.\n");
    let text = install_in(&home, "codex")
        .expect("install works")
        .expect("codex has an instruction file");
    assert!(text.contains("warning:"), "{text}");
    assert!(text.contains("AGENTS.override.md"), "{text}");
    assert_eq!(home.read(".codex/AGENTS.md"), block_text());
}

#[test]
fn an_empty_codex_override_file_adds_no_warning() {
    let home = Home::new("empty-override");
    home.write(".codex/AGENTS.override.md", "");
    let text = install_in(&home, "codex")
        .expect("install works")
        .expect("codex has an instruction file");
    assert!(!text.contains("warning:"), "{text}");
}

#[test]
fn a_home_that_is_not_known_is_a_typed_error_not_a_relative_write() {
    let env = DirectWriteEnv::with(
        crate::agent_harness_targets::OsLayout::Linux,
        PathBuf::new(),
        None,
        None,
        None,
    );
    let error = run(Verb::Install, "claude", &env).expect_err("no home means no path");
    assert!(
        matches!(error, InstructionBlockError::NoDirectory { .. }),
        "{error:?}"
    );
}
