// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the instruction block step as the install flow runs it:
//! after the registration step, its failure as exit code 1, that another
//! harness still installs after one file fails, and that skill-only uninstall
//! leaves the block alone.
//!
//! ## Owns
//! - Exit codes and call counts of `run_with_skills` with the real block step
//!
//! ## Does not own
//! - The block text, its bytes, or the file resolution
//!   (`instruction_block_tests`, `instruction_block_targets_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::tests::{args, fake_exe};
use super::*;
use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::instruction_block::{BLOCK_ID, InstructionBlockError};
use crate::instruction_block_test_support::Home;
use std::cell::Cell;
use std::path::Path;

/// Run `clio install` or `clio uninstall` for `harness` against a temporary
/// home, with the real block step. Each registration call counts in `calls`.
fn run_cli(verb: Verb, harness: &str, home: &Path, calls: &Cell<u32>) -> ExitCode {
    let env = || DirectWriteEnv::with(OsLayout::Linux, home.to_path_buf(), None, None, None);
    let install_call = |_: &HarnessRecord, _: &Path| -> Result<String, DelegateError> {
        calls.set(calls.get() + 1);
        Ok("registered".to_owned())
    };
    let uninstall_call = |_: &HarnessRecord| -> Result<String, DelegateError> {
        calls.set(calls.get() + 1);
        Ok("unregistered".to_owned())
    };
    let skill = |_: Verb, _: Option<&HarnessRecord>, _: &DirectWriteEnv, _: bool| Ok(());
    let steps = Steps {
        skill: &skill,
        block: &instruction_block::step,
    };
    run_with_steps(
        verb,
        &args(&["--harness", harness]),
        &|| Ok(fake_exe()),
        &env,
        &install_call,
        &uninstall_call,
        &steps,
    )
}

#[test]
fn a_broken_block_fails_the_install_after_the_registration_ran() {
    let home = Home::new("cli-broken");
    let broken = format!("<!-- clio:begin {BLOCK_ID} -->\nold\n");
    home.write(".claude/CLAUDE.md", &broken);
    let calls = Cell::new(0);
    let code = run_cli(Verb::Install, "claude", &home.root, &calls);
    assert_eq!(code, ExitCode::from(1));
    assert_eq!(calls.get(), 1, "the registration step must still run");
    assert_eq!(home.read(".claude/CLAUDE.md"), broken);
}

#[test]
fn a_broken_file_does_not_stop_another_harness_from_installing() {
    let home = Home::new("cli-other");
    home.write(
        ".claude/CLAUDE.md",
        &format!("<!-- clio:end {BLOCK_ID} -->\n"),
    );
    let calls = Cell::new(0);
    assert_eq!(
        run_cli(Verb::Install, "claude", &home.root, &calls),
        ExitCode::from(1)
    );
    assert_eq!(
        run_cli(Verb::Install, "codex", &home.root, &calls),
        ExitCode::SUCCESS
    );
    assert_eq!(calls.get(), 2);
    assert!(
        home.read(".codex/AGENTS.md")
            .contains(&format!("<!-- clio:begin {BLOCK_ID} -->"))
    );
}

#[test]
fn uninstall_removes_the_block_after_the_registration_step() {
    let home = Home::new("cli-uninstall");
    let calls = Cell::new(0);
    assert_eq!(
        run_cli(Verb::Install, "codex", &home.root, &calls),
        ExitCode::SUCCESS
    );
    assert_eq!(
        run_cli(Verb::Uninstall, "codex", &home.root, &calls),
        ExitCode::SUCCESS
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(home.read(".codex/AGENTS.md"), "");
}

#[test]
fn skill_only_uninstall_never_runs_the_block_step() {
    let home = Home::new("cli-skill-only");
    let skill_only_block = |_: Verb,
                            _: &HarnessRecord,
                            _: &DirectWriteEnv|
     -> Result<Option<String>, InstructionBlockError> {
        panic!("the skill-only uninstall must not touch the instruction block")
    };
    let never_registers = |_: &HarnessRecord, _: &Path| -> Result<String, DelegateError> {
        panic!("skill-only never registers")
    };
    let never_unregisters = |_: &HarnessRecord| -> Result<String, DelegateError> {
        panic!("skill-only never unregisters")
    };
    let skill = |_: Verb, _: Option<&HarnessRecord>, _: &DirectWriteEnv, _: bool| Ok(());
    let steps = Steps {
        skill: &skill,
        block: &skill_only_block,
    };
    let code = run_with_steps(
        Verb::Uninstall,
        &args(&["--skill-only", "--harness", "codex"]),
        &|| Ok(fake_exe()),
        &|| DirectWriteEnv::with(OsLayout::Linux, home.root.clone(), None, None, None),
        &never_registers,
        &never_unregisters,
        &steps,
    );
    assert_eq!(code, ExitCode::SUCCESS);
}
