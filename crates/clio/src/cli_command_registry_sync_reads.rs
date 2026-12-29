// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the registry record of the `clio sync` list
//! verb.
//!
//! ## Owns
//! - The record of `sync dead-letter list`, and its flags
//!
//! ## Does not own
//! - The other sync records (see the parent module)
//! - The verb's tool call and view (see `sync_cli` and `sync_cli_render`)
//!
//! ## Boundary
//!
//! Changes to the list verb's flags or summary text should normally require
//! changes here. Changes to what the list holds should not.
//!
//! Keep this module focused on the sync list record.

use super::SYNC_UNPRINTED;
use crate::cli_command_registry::GLOBAL_OUTPUT;
use crate::cli_command_spec::{CommandSpec, Example, Flag, Section};

/// `clio sync dead-letter list`.
pub(super) const SYNC_DEAD_LETTER_LIST: CommandSpec = CommandSpec {
    name: "sync dead-letter list",
    aliases: &[],
    summary: "List the open sync dead letters, oldest first: mutation id, bank, reason code, and first-seen time",
    notes: &[
        "reads one page through the in-process tool the MCP surface serves, changes nothing, and never shows content or error text; `total` is the number of rows before paging",
    ],
    positionals: &[],
    documented: &[
        Flag::text(
            "banks",
            "a,b",
            "Selects the banks the list covers; `sync_cli::banks_arg` splits the comma list and refuses one that names no bank.",
        ),
        Flag::uint(
            "limit",
            "N",
            "Rows to return: 50 when omitted, 200 at most.",
        ),
        Flag::uint(
            "offset",
            "N",
            "Rows to skip before the page; 0 when omitted.",
        ),
        GLOBAL_OUTPUT,
    ],
    accepted_extra: SYNC_UNPRINTED,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new("clio sync dead-letter list", None),
        Example::new(
            "clio sync dead-letter list --banks default --limit 20 -o json",
            None,
        ),
    ],
    tool: Some("sync_dead_letter_list"),
    section: Section::Read,
};
