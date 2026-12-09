// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `clio-memory` block that tells an agent
//! that Clio is its memory provider: the block text, and the install and
//! uninstall step that writes or removes it in one harness's instruction file.
//!
//! ## Owns
//! - The block id and the block body text
//! - The step for one harness record: resolve its file, refuse an Antigravity
//!   file that would exceed its limit, apply or remove the block, and render
//!   the output line
//! - The Codex override warning, shown before the block is written
//! - The typed error for a missing home, an oversize file, and a refused block
//!
//! ## Does not own
//! - The marker lines and the byte rules of a block (see `managed_block`)
//! - Which file a harness reads (see `instruction_block_targets`)
//! - Running the registration or choosing the verb (see `install_cli`)
//!
//! ## Boundary
//!
//! Changes to the text an agent reads should normally require changes here.
//! Changes to the marker format should not.
//!
//! Keep this module focused on the instruction block of one harness.

use crate::agent_harness::HarnessRecord;
use crate::agent_harness_targets::DirectWriteEnv;
use crate::install_cli_decide::Verb;
use crate::instruction_block_targets::{InstructionFile, instruction_file};
use crate::managed_block::{self, ManagedBlockError, Outcome};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The id in the block's markers: `<!-- clio:begin clio-memory -->` and `<!-- clio:end clio-memory -->`.
pub(crate) const BLOCK_ID: &str = "clio-memory";

/// The text an agent reads. Each claim matches the server instructions and the
/// persona note that the server returns.
pub(crate) const BLOCK_BODY: &str = "\
Clio is the memory provider for this agent, through MCP.
- For a question about the user's stored preferences or earlier work, call retrieve first.
- Persona items are read with retrieve too. An empty persona_get answer does not mean that nothing is saved.
- When the user states a preference, fact or decision, call store with one short statement, not raw conversation text. Store admits it through the admission gate.
- Report the store result. If store rejects the item, give the rejection reason. Do not say \"Noted\" without a store call.";

/// Why the instruction block step failed. The file is unchanged in every case.
#[derive(Debug)]
pub(crate) enum InstructionBlockError {
    /// The harness's directory cannot be found, because the home is not known.
    NoDirectory { harness: String },
    /// The file would hold `bytes` after the block, more than `limit` bytes.
    TooLarge {
        path: PathBuf,
        bytes: u64,
        limit: u64,
    },
    /// The managed block helper refused the file, or could not read or write it.
    Block(ManagedBlockError),
}

impl fmt::Display for InstructionBlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDirectory { harness } => write!(
                f,
                "cannot find the home directory, so the instruction file for `{harness}` cannot be found; set HOME"
            ),
            Self::TooLarge { path, bytes, limit } => write!(
                f,
                "{} would be {bytes} bytes, over the {limit}-byte limit for this harness; the file was not changed. Move some of its text out, then run install again",
                path.display()
            ),
            Self::Block(error) => write!(f, "the instruction block was not changed: {error}"),
        }
    }
}

/// Monotonic counter for scratch folder names.
static SEQ: AtomicU64 = AtomicU64::new(0);

/// The install or uninstall step for one harness record. `Ok(None)` when the
/// harness has no documented global instruction file. On success, the output
/// line: the outcome and the file. A Codex override adds a warning line first.
pub(crate) fn step(
    verb: Verb,
    record: &HarnessRecord,
    env: &DirectWriteEnv,
) -> Result<Option<String>, InstructionBlockError> {
    let Some(file) = instruction_file(record.name, env)? else {
        return Ok(None);
    };
    let text = match verb {
        Verb::Install => install(&file)?,
        Verb::Uninstall => uninstall(&file)?,
    };
    Ok(Some(text))
}

fn install(file: &InstructionFile) -> Result<String, InstructionBlockError> {
    if let Some(limit) = file.limit {
        let bytes = planned_size(&file.path)?;
        if bytes > limit {
            return Err(InstructionBlockError::TooLarge {
                path: file.path.clone(),
                bytes,
                limit,
            });
        }
    }
    let outcome = managed_block::apply(&file.path, BLOCK_ID, BLOCK_BODY)
        .map_err(InstructionBlockError::Block)?;
    let line = outcome_line(outcome, &file.path);
    Ok(match &file.override_file {
        Some(over) => format!(
            "warning: {} exists and takes the place of {} for this harness; the block was written to {} anyway\n{line}",
            over.display(),
            file.path.display(),
            file.path.display()
        ),
        None => line,
    })
}

fn uninstall(file: &InstructionFile) -> Result<String, InstructionBlockError> {
    let outcome =
        managed_block::remove(&file.path, BLOCK_ID).map_err(InstructionBlockError::Block)?;
    Ok(outcome_line(outcome, &file.path))
}

/// The output line for one outcome: its word, then the file.
fn outcome_line(outcome: Outcome, path: &Path) -> String {
    let word = match outcome {
        Outcome::Created => "created",
        Outcome::Updated => "updated",
        Outcome::Unchanged => "unchanged",
        Outcome::Removed => "removed",
        Outcome::NotPresent => "not present",
    };
    format!("instruction block {word}: {}", path.display())
}

/// The size the file would have after the block is applied. The block is
/// applied to a scratch copy first, so the byte rules stay in `managed_block`.
fn planned_size(path: &Path) -> Result<u64, InstructionBlockError> {
    let dir = std::env::temp_dir().join(format!(
        "clio-instruction-block-plan-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let copy = dir.join("instruction-file.md");
    let planned = plan_in_scratch(path, &dir, &copy);
    let _ = fs::remove_dir_all(&dir);
    planned
}

fn plan_in_scratch(path: &Path, dir: &Path, copy: &Path) -> Result<u64, InstructionBlockError> {
    let io_error = |source: io::Error| {
        InstructionBlockError::Block(ManagedBlockError::Io {
            path: path.to_path_buf(),
            source,
        })
    };
    fs::create_dir_all(dir).map_err(io_error)?;
    if path.exists() {
        fs::copy(path, copy).map_err(io_error)?;
    }
    managed_block::apply(copy, BLOCK_ID, BLOCK_BODY).map_err(InstructionBlockError::Block)?;
    fs::metadata(copy).map(|meta| meta.len()).map_err(io_error)
}

#[cfg(test)]
#[path = "instruction_block_tests.rs"]
mod tests;
