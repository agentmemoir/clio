// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the registry records of the `clio compliance`
//! list verbs.
//!
//! ## Owns
//! - The records of `request-list`, `erasure-list`, `subject-list`, and
//!   `subject-banks`, and their page flags
//!
//! ## Does not own
//! - The other compliance records (see the parent module and its `requests` sibling)
//! - The verbs' tool calls and views (see `compliance_read_cli`)
//!
//! ## Boundary
//!
//! Changes to a list verb's flags or summary text should normally require changes
//! here. Changes to what a list holds should not.
//!
//! Keep this module focused on the compliance list records.

use super::COMPLIANCE_REQUEST_EVENTS;
use crate::cli_command_registry::{GLOBAL_ACTOR, GLOBAL_BANK, GLOBAL_OUTPUT};
use crate::cli_command_spec::{CommandSpec, Example, Flag};

const LIMIT: Flag = Flag::uint(
    "limit",
    "N",
    "Rows to return: 50 when omitted, 200 at most.",
);
const OFFSET: Flag = Flag::uint(
    "offset",
    "N",
    "Rows to skip before the page; 0 when omitted.",
);
const SUBJECT: Flag = Flag {
    required: true,
    ..Flag::text("subject-id", "ID", "The data subject to look for.")
};
const LIST_NOTE: &str = "reads one page through the in-process tool the MCP surface serves, changes nothing, and reports `total`, the number of rows before paging";

/// What the list records share: read-only verbs, with the globals the request
/// verbs accept.
const LIST_BASE: CommandSpec = CommandSpec {
    notes: &[LIST_NOTE],
    ..COMPLIANCE_REQUEST_EVENTS
};

/// `clio compliance request-list`.
pub(crate) const COMPLIANCE_REQUEST_LIST: CommandSpec = CommandSpec {
    name: "compliance request-list",
    summary: "List the stored subject requests of the bank with their state and times, by request id (requires --actor harness|system)",
    documented: &[LIMIT, OFFSET, GLOBAL_BANK, GLOBAL_ACTOR, GLOBAL_OUTPUT],
    examples: &[
        Example::new("clio compliance request-list --actor harness", None),
        Example::new(
            "clio compliance request-list --limit 20 --offset 20 --actor system -o json",
            None,
        ),
    ],
    tool: Some("subject_request_list"),
    ..LIST_BASE
};

/// `clio compliance erasure-list`.
pub(crate) const COMPLIANCE_ERASURE_LIST: CommandSpec = CommandSpec {
    name: "compliance erasure-list",
    summary: "List past erasures of the bank from the content-free erasure records, newest first (requires --actor harness|system)",
    documented: &[LIMIT, OFFSET, GLOBAL_BANK, GLOBAL_ACTOR, GLOBAL_OUTPUT],
    examples: &[
        Example::new("clio compliance erasure-list --actor harness", None),
        Example::new(
            "clio compliance erasure-list --limit 20 --actor system -o json",
            None,
        ),
    ],
    tool: Some("erasure_list"),
    ..LIST_BASE
};

/// `clio compliance subject-list`.
pub(crate) const COMPLIANCE_SUBJECT_LIST: CommandSpec = CommandSpec {
    name: "compliance subject-list",
    summary: "List the data subjects that hold items in the bank with their item counts (requires --actor harness|system)",
    documented: &[LIMIT, OFFSET, GLOBAL_BANK, GLOBAL_ACTOR, GLOBAL_OUTPUT],
    examples: &[
        Example::new("clio compliance subject-list --actor harness", None),
        Example::new(
            "clio compliance subject-list --limit 20 --offset 20 --actor system -o json",
            None,
        ),
    ],
    tool: Some("subject_list"),
    ..LIST_BASE
};

/// `clio compliance subject-banks`.
pub(crate) const COMPLIANCE_SUBJECT_BANKS: CommandSpec = CommandSpec {
    name: "compliance subject-banks",
    summary: "List the banks you may access that hold one data subject (requires --actor harness|system)",
    documented: &[
        SUBJECT,
        LIMIT,
        OFFSET,
        GLOBAL_BANK,
        GLOBAL_ACTOR,
        GLOBAL_OUTPUT,
    ],
    examples: &[
        Example::new(
            "clio compliance subject-banks --subject-id s1 --actor harness",
            None,
        ),
        Example::new(
            "clio compliance subject-banks --subject-id s1 --actor system -o json",
            None,
        ),
    ],
    tool: Some("subject_banks"),
    ..LIST_BASE
};

#[cfg(test)]
#[path = "cli_command_registry_compliance_reads_tests.rs"]
mod tests;
