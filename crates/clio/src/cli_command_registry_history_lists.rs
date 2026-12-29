// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the static records of the two commands that
//! list a whole bank's history: `task list` and `failure list`.
//!
//! ## Owns
//! - Their positionals, page flags, and examples
//!
//! ## Does not own
//! - The other task and history records and their order (see
//!   `cli_command_registry_task_history`)
//! - The command semantics (see `cli_read_history_lists`)
//!
//! ## Boundary
//!
//! Changes to these two commands' flags or summary text should normally require
//! changes here. Changes to their implementations should not.
//!
//! Keep this module focused on the two history list records.

use crate::cli_command_registry::{GLOBAL_BANK, GLOBAL_OUTPUT};
use crate::cli_command_registry_task_history::UNPRINTED_GLOBALS;
use crate::cli_command_spec::{CommandSpec, Example, Flag, Positional, Section};

/// The optional `TASK_ID` positional of `failure list`.
const FAILURE_LIST_TASK_ID: Positional = Positional {
    label: "TASK_ID",
    required: false,
    description: "The task whose failures are listed; when that id has no recorded failures, `failures_for_task` also lists failures of tasks with a similar definition. Omitted, `failure_list` answers every failure of the bank.",
};

/// The rows of a bank-wide page to skip.
const OFFSET: Flag = Flag::uint(
    "offset",
    "N",
    "Skips rows before the page of the bank-wide list; 0 when omitted.",
);

/// `clio task list`: every task of the bank, over the `task_list` tool.
pub(crate) const TASK_LIST: CommandSpec = CommandSpec {
    name: "task list",
    aliases: &[],
    summary: "the latest version of every task, newest first",
    notes: &[],
    positionals: &[],
    documented: &[
        Flag {
            default: Some("50"),
            ..Flag::uint(
                "limit",
                "N",
                "Caps the tasks; defaults to 50 when omitted; a limit above 200 is lowered to 200.",
            )
        },
        OFFSET,
        GLOBAL_BANK,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: UNPRINTED_GLOBALS,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new("clio task list --db ./memory.db", None),
        Example::new("clio task list --limit 10 --offset 10 -o json", None),
    ],
    tool: Some("task_list"),
    section: Section::Read,
};

/// `clio failure list`: the failures recorded against one task over the
/// `failures_for_task` tool, or every failure of the bank.
pub(crate) const FAILURE_LIST: CommandSpec = CommandSpec {
    name: "failure list",
    aliases: &[],
    summary: "recorded failures, of one task or of the whole bank",
    notes: &[],
    positionals: &[FAILURE_LIST_TASK_ID],
    documented: &[
        Flag::uint(
            "limit",
            "N",
            "Caps the failures; omitted, it is 20 with a TASK_ID and 50 without; a limit above 200 is lowered to 200.",
        ),
        OFFSET,
        GLOBAL_BANK,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: UNPRINTED_GLOBALS,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new("clio failure list t-1 --limit 10 --db ./memory.db", None),
        Example::new("clio failure list -o json", None),
    ],
    tool: Some("failures_for_task"),
    section: Section::Read,
};
