// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for finding the global instruction file that
//! each harness reads on this machine, with the size limit and the override
//! file that apply to it.
//!
//! ## Owns
//! - The four documented instruction files: Claude Code, Codex, `OpenCode`, and
//!   Antigravity
//! - The Codex override file that takes the place of `AGENTS.md` at the same
//!   level, when it holds text
//! - The Antigravity per-file byte limit
//!
//! ## Does not own
//! - The block text, its bytes, or its write (see `instruction_block` and
//!   `managed_block`)
//! - The config roots themselves (see `agent_harness_targets`)
//!
//! ## Boundary
//!
//! Changes to which file a harness reads should normally require changes here.
//! Changes to the block text or to how it is written should not.
//!
//! Keep this module focused on resolving instruction files.

use crate::agent_harness_targets::DirectWriteEnv;
use crate::instruction_block::InstructionBlockError;
use std::fs;
use std::path::PathBuf;

/// The most bytes Antigravity reads from one global rule file.
pub(crate) const ANTIGRAVITY_LIMIT: u64 = 24_000;

/// A harness's global instruction file on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstructionFile {
    /// The file the block is written to.
    pub path: PathBuf,
    /// The largest size the harness reads from `path`, when it has a limit.
    pub limit: Option<u64>,
    /// A non-empty file that the harness reads instead of `path`, when one exists.
    pub override_file: Option<PathBuf>,
}

/// The instruction file for the canonical harness `name`. `Ok(None)` for a
/// harness with no documented global instruction file. `Err` when the
/// directory cannot be found because the home is not known.
pub(crate) fn instruction_file(
    name: &str,
    env: &DirectWriteEnv,
) -> Result<Option<InstructionFile>, InstructionBlockError> {
    let (root, file, limit) = match name {
        "claude" => (env.claude_root(), "CLAUDE.md", None),
        "codex" => (env.codex_root(), "AGENTS.md", None),
        "opencode" => (env.opencode_root(), "AGENTS.md", None),
        "antigravity" => (env.gemini_root(), "GEMINI.md", Some(ANTIGRAVITY_LIMIT)),
        _ => return Ok(None),
    };
    let dir = root.ok_or_else(|| InstructionBlockError::NoDirectory {
        harness: name.to_owned(),
    })?;
    let override_file = (name == "codex")
        .then(|| dir.join("AGENTS.override.md"))
        .filter(|path| fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0));
    Ok(Some(InstructionFile {
        path: dir.join(file),
        limit,
        override_file,
    }))
}

#[cfg(test)]
#[path = "instruction_block_targets_tests.rs"]
mod tests;
