// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the steps that an install or uninstall
//! runs around one harness registration: the pair of injected steps, and the
//! output and exit code of the instruction block step.
//!
//! ## Owns
//! - The `Steps` pair and the `BlockStep` type
//! - The block step's output: its line on success, and a plain failure with
//!   exit code 1 on error
//! - A block step that writes nothing, for tests
//!
//! ## Does not own
//! - The skill step (see `install_cli`)
//! - The instruction file and the block text (see `instruction_block`)
//!
//! ## Boundary
//!
//! Changes to how the block step reports its outcome should normally require
//! changes here. Changes to the registration itself should not.
//!
//! Keep this module focused on the steps around a registration.

use crate::agent_harness::HarnessRecord;
use crate::agent_harness_targets::DirectWriteEnv;
use crate::install_cli::{SkillStep, fail};
use crate::install_cli_decide::Verb;
use crate::instruction_block::InstructionBlockError;
use std::process::ExitCode;

/// The instruction block step: writes or removes the block for one harness
/// record. `Ok(None)` for a harness with no instruction file.
pub(crate) type BlockStep<'a> = &'a dyn Fn(
    Verb,
    &HarnessRecord,
    &DirectWriteEnv,
) -> Result<Option<String>, InstructionBlockError>;

/// The steps a run calls, injected so a test can decide each one. `skill` runs
/// first, and its failure stops the run. `block` runs after the registration
/// step, whatever that step reported.
pub(crate) struct Steps<'a> {
    pub skill: SkillStep<'a>,
    pub block: BlockStep<'a>,
}

/// Run the block step and print its line on success. A block failure is a
/// plain failure with exit code 1.
pub(crate) fn run_block_step(
    verb: Verb,
    record: &HarnessRecord,
    env: &DirectWriteEnv,
    step: BlockStep<'_>,
) -> ExitCode {
    match step(verb, record, env) {
        Ok(Some(text)) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(error) => fail(verb, &error.to_string()),
    }
}

#[cfg(test)]
#[path = "install_cli_steps_tests.rs"]
mod tests;
