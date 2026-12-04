// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the table of skill packages that `clio install` writes into every skill root: the embedded `clio-mcp` package, and the `clio-recall` and `clio-remember` packages that point the agent at it.
//!
//! ## Owns
//! - The asset table of each package, in write order, with its router file first
//! - The package directory name of each package
//!
//! ## Does not own
//! - The `clio-mcp` asset table (`clio_mcp::skill_assets`)
//! - Writing, planning, or removing a package (`skill_install`, `skill_uninstall`)
//! - The Claude session-start pointer (`claude_pointer`)
//!
//! ## Boundary
//!
//! Adding a package here adds it to every skill root that gets skills. Changes to the text of a package belong in `skills/`.
//!
//! Keep this module focused on the package table.

use crate::skill_install::SKILL_DIR_NAME;
use clio_mcp::skill_assets::SKILL_ASSETS;

/// The recall package: one router file that says when to call `retrieve`.
const RECALL_ASSETS: &[(&str, &str)] = &[(
    "SKILL.md",
    include_str!("../../../skills/clio-recall/SKILL.md"),
)];

/// The remember package: one router file that says when to call `store`.
const REMEMBER_ASSETS: &[(&str, &str)] = &[(
    "SKILL.md",
    include_str!("../../../skills/clio-remember/SKILL.md"),
)];

/// Every package written into each skill root, as `(directory name, assets)` in write order. Each asset list starts with the package's router file.
pub(crate) const PACKAGES: &[(&str, &[(&str, &str)])] = &[
    (SKILL_DIR_NAME, SKILL_ASSETS),
    ("clio-recall", RECALL_ASSETS),
    ("clio-remember", REMEMBER_ASSETS),
];

#[cfg(test)]
#[path = "skill_packages_tests.rs"]
mod tests;
