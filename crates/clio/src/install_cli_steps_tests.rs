// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the block step's exit code: success for a written or
//! absent block, and a plain failure with exit code 1 for a refused block.
//!
//! ## Owns
//! - Exit codes of `run_block_step` for each step result
//!
//! ## Does not own
//! - The block text or its file effects (`instruction_block_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::agent_harness::resolve;
use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::instruction_block::InstructionBlockError;
use crate::managed_block::ManagedBlockError;
use std::path::PathBuf;

fn env() -> DirectWriteEnv {
    DirectWriteEnv::with(OsLayout::Linux, PathBuf::new(), None, None, None)
}

#[test]
fn a_written_block_exits_0() {
    let step = |_: Verb, _: &HarnessRecord, _: &DirectWriteEnv| {
        Ok(Some("instruction block created: x".to_owned()))
    };
    let record = resolve("codex").expect("a known harness");
    assert_eq!(
        run_block_step(Verb::Install, record, &env(), &step),
        ExitCode::SUCCESS
    );
}

#[test]
fn a_harness_without_a_file_exits_0_and_prints_nothing() {
    let step = |_: Verb, _: &HarnessRecord, _: &DirectWriteEnv| Ok(None);
    let record = resolve("cursor").expect("a known harness");
    assert_eq!(
        run_block_step(Verb::Install, record, &env(), &step),
        ExitCode::SUCCESS
    );
}

#[test]
fn a_refused_block_exits_1() {
    let step = |_: Verb, _: &HarnessRecord, _: &DirectWriteEnv| {
        Err(InstructionBlockError::Block(
            ManagedBlockError::BodyHasMarker,
        ))
    };
    let record = resolve("claude").expect("a known harness");
    assert_eq!(
        run_block_step(Verb::Install, record, &env(), &step),
        ExitCode::from(1)
    );
}
