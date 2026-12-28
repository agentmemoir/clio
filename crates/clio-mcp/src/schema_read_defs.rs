// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for schema-published read tool definitions
//! (bound on the shared dispatcher by `read_tools`).
//!
//! ## Owns
//! - `inputSchema` definitions for read/retrieve/compose/inspect Core tools
//! - The `retrieve` and `compose_context` row descriptions: the per-hit score
//!   contracts and the new bounded rendering, plus the pack channel's forms,
//!   its narrative-only warning, its shared budget, and the marked fallback
//! - The `retrieve` read controls whose contract is one short line, including
//!   the temporal-window `query_anchor`
//!
//! ## Does not own
//! - The long published property blocks (`schema_read_props` owns the read
//!   controls whose contract needs more than a line)
//! - Write-set definitions (see `schema_defs`)
//! - Pack assembly or dispatch
//!
//! ## Boundary
//!
//! Changes to a read tool's parameter contract should normally require changes here.
//! Changes to pack packaging or write tools should not require changes here.
//!
//! Keep this module focused on read-tool schema definitions.

use crate::schema_defs::{
    ALLOW_UNKNOWN_SUBJECT, DOMAINS, TIME_AXES, ToolDef, arr, b, context_prop, en, num, s,
};
use crate::schema_read_props::{
    entity_summary_prop, fidelity_prop, include_entities_prop, include_exact_prop, min_scores_prop,
    provenance_floor_prop,
};
use serde_json::{Value, json};
/// Schema-published read tools (bound on the shared dispatcher by `read_tools`).
#[allow(clippy::too_many_lines)]
pub(crate) fn read_defs() -> Vec<ToolDef> {
    let read = |name: &'static str,
                desc: &'static str,
                required: &'static [&'static str],
                props: Vec<(&'static str, Value)>| {
        let mut props = props;
        // Common parameters, present on every read tool (additive).
        props.push((
            "bank",
            s("Isolation key; overrides the connection default when present."),
        ));
        props.push((
            "actor",
            en(
                "Attribution actor.",
                &["agent", "harness", "user", "system"],
            ),
        ));
        props.push(("explain", b("Return a PII-safe score/domain/hop trace.")));
        ToolDef {
            name,
            description: desc,
            required,
            props,
        }
    };
    vec![
        read(
            "get",
            "Clio fetches exactly by id (metadata + refs). A soft-deleted item is still returned, marked by two top-level booleans: `discarded` (operations removal) and `archived` (hygiene archive). A hub-distilled unit also carries a `freshness` key: its proof count, last reconciliation, stale state and reason, and the per-revision evidence trail (source ids and times only).",
            &["item_id"],
            vec![("item_id", s("Item id."))],
        ),
        read(
            "get_snapshot",
            "Clio returns the authoritative structured snapshot only. It also carries two top-level booleans: `discarded` (operations removal) and `archived` (hygiene archive).",
            &["item_id"],
            vec![("item_id", s("Item id."))],
        ),
        read(
            "get_gist",
            "Clio returns the non-authoritative prose gist only. It also carries two top-level booleans: `discarded` (operations removal) and `archived` (hygiene archive).",
            &["item_id"],
            vec![("item_id", s("Item id."))],
        ),
        read(
            "summarize",
            "Clio regenerates the prose gist for one item (`scope` = item id) or every active item in the resolved bank (`scope` = \"bank\") from existing snapshots; snapshots are never altered. Archived and discarded items are reported as skipped, never summarized.",
            &["scope"],
            vec![
                (
                    "scope",
                    s("Item id, or the literal string \"bank\" for the whole resolved bank."),
                ),
                (
                    "dry_run",
                    b("Report the gists that would be regenerated without persisting them."),
                ),
            ],
        ),
        read(
            "maintenance_status",
            "Clio reports leaf queryability, dirty ancestors, pressure/trigger; 256 per band; unavailable/incomplete not fatal.",
            &[],
            vec![
                ("item_id", s("Optional item id.")),
                ("timestamp", s("Status time; defaults to now.")),
            ],
        ),
        read(
            "intent_gate",
            "Clio returns whether retrieval is needed for this turn.",
            &["turn_text"],
            vec![("turn_text", s("Turn text to classify."))],
        ),
        read(
            "retrieve",
            "Clio is the memory provider. Call retrieve first to recall stored context, when an \
             answer may depend on the person's preferences or earlier work. \
             Adaptive dense + lexical + optional graph retrieval. A hit may carry `entity_match`, \
             a derived display-only inference that the query text mentions one of the hit's \
             `entities[]` names under the documented containment rule; it is not a verification \
             result, not a span-verified fact, and not a ranking signal. Each hit's \
             `scores.age_factor` is the retention factor applied to `scores.final`: a pure number \
             derived from timestamps and constants, in the bank's `[retention_floor, 1]` range \
             (exactly `1` when the curve is off), and never null for a returned hit. Each hit's \
             `scores.trust_factor` is the trust multiplier applied to `scores.final` at the \
             shaping site: a finite number in `[the smallest configured trust ratio, 1.0]`, always \
             present, that only reorders hits and never changes `category`, `epistemic_kind`, or \
             `confidence`; it is not a confidence value. A hit may also carry `exact_render`, a \
             bounded rendering of its authoritative half: it is content, it is absent unless the \
             request asks for it, and it never substitutes for the `get_snapshot` read of the \
             exact stored value.",
            &["query"],
            vec![
                ("query", s("Natural-language query.")),
                ("domains", arr("Domain filter.", &en("A domain.", &DOMAINS))),
                ("limit", num("Optional hit cap.")),
                ("as_of", s("Optional point-in-time read.")),
                (
                    "time_axis",
                    en("Bi-temporal axis (default valid).", &TIME_AXES),
                ),
                (
                    "query_anchor",
                    s(
                        "Optional RFC 3339 anchor (explicit UTC offset) for relative temporal expressions such as \"last week\"; without it the temporal arm does not run.",
                    ),
                ),
                ("expand_graph", b("Optional graph expansion.")),
                ("budget_tokens", num("Optional injection budget.")),
                (
                    "recall_scope",
                    en(
                        "Recall scope: full (default) or consolidated_only.",
                        &["full", "consolidated_only"],
                    ),
                ),
                (
                    "prefer_consolidated",
                    b(
                        "Drop raw items whose consolidated parent is also returned; freed slots backfill.",
                    ),
                ),
                ("min_scores", min_scores_prop()),
                ("provenance_floor", provenance_floor_prop()),
                ("include_entities", include_entities_prop()),
                ("entity_summary", entity_summary_prop()),
                ("include_exact", include_exact_prop()),
            ],
        ),
        read(
            "compose_context",
            "Clio returns the bounded context pack under the token budget. Each \
             included hit contributes one form: flow (default) is the narrative \
             channel and must not be the only source of a numeric or \
             identity-bearing claim, so read `get_snapshot` for the exact \
             stored value; exact prefers each hit's bounded rendering, charged \
             against this same budget_tokens. A hit with no rendering \
             contributes its gist instead; a hit with neither a rendering nor a \
             gist is marked as a reference rather than silently replaced by its \
             identifier, and so is a hit whose rendering did not fit the \
             remaining budget. The pack's per-form tally counts every form.",
            &["budget_tokens"],
            vec![
                ("query", s("Optional query.")),
                ("domains", arr("Domain filter.", &en("A domain.", &DOMAINS))),
                ("budget_tokens", num("Token budget.")),
                ("as_of", s("Optional point-in-time read.")),
                (
                    "time_axis",
                    en("Bi-temporal axis (default valid).", &TIME_AXES),
                ),
                (
                    "query_anchor",
                    s(
                        "Optional RFC 3339 anchor (explicit UTC offset) for relative temporal expressions such as \"last week\"; without it the temporal arm does not run.",
                    ),
                ),
                ("expand_graph", b("Optional graph expansion.")),
                (
                    "recall_scope",
                    en(
                        "Memory-section scope: full (default) or consolidated_only.",
                        &["full", "consolidated_only"],
                    ),
                ),
                (
                    "prefer_consolidated",
                    b(
                        "Drop raw items whose consolidated parent is also returned in the memory section.",
                    ),
                ),
                ("fidelity", fidelity_prop()),
            ],
        ),
        read(
            "associations",
            "Clio lists co-activation/explicit edges with effective weights.",
            &["item_id"],
            vec![
                ("item_id", s("Item whose neighbors are listed.")),
                ("min_weight", num("Optional minimum effective weight.")),
            ],
        ),
        read(
            "persona_get",
            "Call it to read Clio's current bounded persona object, including optional source context per entry. Items with category persona are not in this document. Read them with retrieve.",
            &[],
            vec![("budget_tokens", num("Optional persona budget."))],
        ),
        read(
            "task_get",
            "Clio fetches a task record, including its optional source context.",
            &["task_id"],
            vec![("task_id", s("Task id."))],
        ),
        read(
            "task_history",
            "Clio lists prior attempts/steps for a task.",
            &["task_id"],
            vec![
                ("task_id", s("Task id.")),
                ("limit", num("Optional limit.")),
            ],
        ),
        read(
            "failures_for_task",
            "Clio lists prior failures for the same or similar task.",
            &["task_id_or_query"],
            vec![
                ("task_id_or_query", s("Task id or free-text query.")),
                ("limit", num("Optional limit.")),
            ],
        ),
        read(
            "memtree_query",
            "Clio queries MemTree leaves/ancestor summaries.",
            &[],
            vec![
                (
                    "time_range",
                    json!({
                        "type": "object",
                        "description": "Optional created_at window.",
                        "properties": {
                            "start": s("Inclusive lower bound."),
                            "end": s("Inclusive upper bound.")
                        },
                        "additionalProperties": false
                    }),
                ),
                ("task_id", s("Optional task id.")),
                ("depth", num("Optional depth cap.")),
                ("limit", num("Optional limit.")),
            ],
        ),
        read(
            "memtree_get",
            "Clio fetches one MemTree node.",
            &["node_id"],
            vec![("node_id", s("Node id."))],
        ),
        read(
            "temporal_history",
            "Clio returns the trajectory for a fact, preference trend, or belief, with optional source context per record.",
            &["target"],
            vec![
                ("target", s("Target item/attribute/belief.")),
                ("as_of", s("Optional point-in-time.")),
                (
                    "time_axis",
                    en("Bi-temporal axis (default valid).", &TIME_AXES),
                ),
            ],
        ),
        read(
            "triple_query",
            "Clio runs pattern query over bi-temporal SPO edges.",
            &[],
            vec![
                ("subject", s("Optional subject.")),
                ("predicate", s("Optional predicate.")),
                ("object", s("Optional object.")),
                ("as_of", s("Optional point-in-time.")),
                (
                    "time_axis",
                    en("Bi-temporal axis (default valid).", &TIME_AXES),
                ),
                ("limit", num("Optional page size (default 50, max 200).")),
                ("offset", num("Optional page offset.")),
            ],
        ),
        read(
            "belief_history",
            "Clio returns the full confidence trajectory for a belief, with the belief's optional source context.",
            &["belief_id_or_proposition"],
            vec![(
                "belief_id_or_proposition",
                s("Belief id or proposition text."),
            )],
        ),
        read(
            "graph_query",
            "Clio runs bounded multi-hop traversal over association edges.",
            &["seed_id"],
            vec![
                ("seed_id", s("Seed item id.")),
                ("max_hops", num("Optional hop cap.")),
                (
                    "edge_type",
                    en("Association kind filter.", &["coactivation", "explicit"]),
                ),
                ("min_weight", num("Optional minimum effective weight.")),
            ],
        ),
        read(
            "inspect",
            "Clio lists items with epistemic_kind, scores, validity windows, and optional source context for authorized readers (never payloads/DEKs).",
            &[],
            vec![
                (
                    "filter",
                    json!({
                        "type": "object",
                        "description": "Optional structured item filter (all fields optional).",
                        "properties": {
                            "category": s("Semantic category filter."),
                            "epistemic_kind": en("Fact or belief.", &["fact", "belief"]),
                            "validity": en(
                                "Validity-state filter.",
                                &["all", "active", "invalidated", "discarded"],
                            ),
                            "time_start": s("Inclusive lower bound on created_at."),
                            "time_end": s("Inclusive upper bound on created_at."),
                            "include_discarded": b("Include operationally discarded items.")
                        },
                        "additionalProperties": false
                    }),
                ),
                ("limit", num("Optional page size (default 50, max 200).")),
                ("offset", num("Optional page offset.")),
                (
                    "item_id",
                    s(
                        "Optional item id: when present, inspect adds a read-only supersession section for this item",
                    ),
                ),
                (
                    "query",
                    s(
                        "Required when item_id is present: the query the supersession check ranks the correction's lineage against",
                    ),
                ),
            ],
        ),
        read(
            "correct",
            "Clio runs an auditable correction via update/invalidate rules; dry-run without `confirm`.",
            &["item_id", "reason"],
            vec![
                (
                    "item_id",
                    s(
                        "Item to correct (or declared attribute key for continuous; a belief id/proposition routes to the authorized context-only correction).",
                    ),
                ),
                (
                    "new_value",
                    // No `type`: a non-string value is serialized, not refused.
                    json!({
                        "description": "Corrected value for item/attribute corrections (a JSON object also replaces the structured snapshot). Required for item and attribute corrections; MUST be omitted for belief context-only corrections, which supply `context` instead — a non-empty `new_value` on a belief correction is rejected (values evolve only via `belief_observe`).",
                    }),
                ),
                (
                    "reason",
                    s("Mandatory non-empty audit reason (never a discard_reason)."),
                ),
                context_prop(),
                (
                    "confirm",
                    b("Perform the correction; default false (dry-run preview)."),
                ),
            ],
        ),
        read(
            "audit_trail",
            "Clio reconstructs value/confidence/evidence history with lineage traversal.",
            &["item_id"],
            vec![("item_id", s("Item id (any revision in the lineage)."))],
        ),
        read(
            "erase_request",
            "Clio runs the compliance crypto-shred request path (never aliases discard). It also \
             removes all persona and attribute rows of the bank.",
            &["subject_id", "legal_basis", "request_id"],
            vec![
                ("subject_id", s("Data subject to erase.")),
                ("legal_basis", s("Legal basis for the request.")),
                ("request_id", s("Caller request id.")),
                (
                    "reason_code",
                    s("Optional machine reason code (default COMPLIANCE_CRYPTO_SHRED)."),
                ),
                (
                    "confirm",
                    b("Perform the erasure; default false (unconfirmed calls never mutate)."),
                ),
                ("allow_unknown_subject", b(ALLOW_UNKNOWN_SUBJECT)),
            ],
        ),
    ]
}

#[cfg(test)]
#[path = "schema_read_defs_tests.rs"]
mod schema_read_defs_tests;

#[cfg(test)]
#[path = "schema_read_defs_exact_tests.rs"]
mod schema_read_defs_exact_tests;
