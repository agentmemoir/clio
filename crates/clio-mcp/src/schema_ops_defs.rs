// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for per-tool JSON Schema definitions for the five
//! operator surfaces, published in the same
//! `tool_schema` pack as the Core catalog.
//!
//! ## Owns
//! - One `inputSchema` per operator tool: `diagnose`, `verify`, `doctor`,
//!   `repair`, `reindex`
//!
//! ## Does not own
//! - Core, additive, hygiene, or portability tool definitions
//! - Tool dispatch or handler semantics (`ops_tools`)
//!
//! ## Boundary
//!
//! Changes to an operator tool's parameter contract should normally require
//! changes here. Changes to operator check logic should not require changes
//! here.
//!
//! Keep this module focused on operator schema definitions.

use crate::schema_defs::{ToolDef, arr, b, en, s};

/// The omitted-`bank` wording `verify` and `doctor` share: the argument then
/// means the server default bank, and the credential's grant has to cover that
/// bank or the call is refused. `reindex` adds the reach a caller without a
/// credential keeps, and `diagnose` publishes its own sentence.
const OMITTED_BANK: &str = "Bank; omitted=server default the credential grant must cover.";

/// `diagnose`'s own `bank` clause: the shared omitted-bank sentence, then the
/// reach only this tool keeps, since its arm reads the argument without ever
/// narrowing an unbound caller to it.
fn diagnose_bank_clause() -> String {
    format!("{OMITTED_BANK} A caller without a credential reads the whole store.")
}

/// The `repair` scope, which is the plan's when a plan is registered, so the
/// grant has to cover the scope the tool acts on and not only the argument. A
/// plan outside the grant is answered as not found, an unbound caller keeps its
/// own `bank` argument, and no scope means no action mutates.
const REPAIR_BANK: &str = "Bank; omitted=plan's bank or credential default. Outside grant: \
                           not found; unbound uses bank; no mutation.";

/// `reindex`'s `dry_run` clause: absent, it follows `confirm`, and a `false`
/// with nothing confirming it is refused as an unconfirmed mutating rebuild.
const REINDEX_DRY_RUN: &str = "Report only; applies nothing and is not ok. Defaults to the \
                               opposite of `confirm`. `false` without `confirm: true` is \
                               refused.";

/// All operator tool definitions (three read-planning + two mutating rows).
#[must_use]
pub fn ops_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "diagnose",
            description: "Clio returns a read-only install/database health snapshot: backend reachability, \
                          schema version, banks, index coverage counts, and embedding \
                          readiness. Never mutates memory. A bound caller's `bank`, when it \
                          passes one, selects the bank inside its grant, and a caller without \
                          a credential gets the whole store whatever it passes.",
            required: &[],
            props: vec![
                ("bank", s(&diagnose_bank_clause())),
                ("timestamp", s("Snapshot time; defaults to now.")),
            ],
        },
        ToolDef {
            name: "verify",
            description: "Clio runs a deeper read-only consistency pass over referential integrity and index coverage; aggregate ok is false when any error-severity finding exists. A pass for a named bank is also not ok while another bank carries an error finding, and names those codes in notes; a bound caller's pass reads no other bank and so carries no such note.",
            required: &[],
            props: vec![
                (
                    "bank",
                    s(&format!(
                        "{OMITTED_BANK} A caller without a credential reads the whole store."
                    )),
                ),
                ("timestamp", s("Report time; defaults to now.")),
            ],
        },
        ToolDef {
            name: "doctor",
            description: "Clio composes an ordered repair plan from verify findings. Default dry_run=true prints the plan and registers nothing; dry_run=false registers the plan and returns its id without touching the store.",
            required: &[],
            props: vec![
                (
                    "bank",
                    s(&format!(
                        "{OMITTED_BANK} A caller without a credential composes the whole store."
                    )),
                ),
                (
                    "dry_run",
                    b("Print the plan only (default true); false registers a concrete plan id."),
                ),
                ("timestamp", s("Composition time; defaults to now.")),
            ],
        },
        ToolDef {
            name: "repair",
            description: "Clio applies allowlisted repairs from a doctor plan id or an explicit action list. confirm=true is required to mutate; unknown actions are refused and successful runs re-verify and report residual findings.",
            required: &[],
            props: vec![
                ("plan_id", s("Doctor-returned plan id to apply.")),
                (
                    "actions",
                    arr(
                        "Explicit allowlisted action ids (used when plan_id is omitted).",
                        &s("One allowlisted action id."),
                    ),
                ),
                ("bank", s(REPAIR_BANK)),
                (
                    "confirm",
                    b("Perform the repairs; default false (refused)."),
                ),
                ("timestamp", s("Repair time; defaults to now.")),
            ],
        },
        ToolDef {
            name: "reindex",
            description: "Clio rebuilds derived dense and/or lexical indexes. confirm=true is the live switch and starts the rebuild; dry_run is report-only, defaulting to the opposite of confirm, so a report-only run applies nothing and is not reported as ok. A live dense rebuild also needs an embedding sidecar.",
            required: &[],
            props: vec![
                (
                    "target",
                    en(
                        "Which derived indexes to rebuild (default all).",
                        &["dense", "lexical", "all"],
                    ),
                ),
                (
                    "bank",
                    s(
                        "Bank; omitted=server default; grant must cover. Without a credential=\
                       every indexable bank; shared bank off rejects.",
                    ),
                ),
                ("dry_run", b(REINDEX_DRY_RUN)),
                ("confirm", b("Start the live rebuild; default false.")),
                ("timestamp", s("Report time; defaults to now.")),
            ],
        },
    ]
}

#[cfg(test)]
#[path = "schema_ops_defs_tests.rs"]
mod schema_ops_defs_tests;
