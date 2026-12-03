// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP `compose_context` read handler: the
//! binding of its arguments to a compose request, and the pack it returns.
//!
//! ## Owns
//! - `compose_context`, and the `*_at` seam that takes the engine clock from
//!   the caller, so tests fix it
//! - The persona entries assembled under the persona budget
//! - The compose trace: its top-level `explanation` object
//!
//! ## Does not own
//! - Composition and retrieval (`clio-retrieve`)
//! - The `retrieve` binding and its read-policy and curve helpers
//!   (`crate::read_retrieve`)
//! - How a bank read-side control resolves (`crate::read_read_policy`)
//!
//! ## Boundary
//!
//! Changes to how `compose_context` binds its arguments or reports its pack
//! should normally require changes here. Changes to the `retrieve` binding
//! should not require changes here.
//!
//! Keep this module focused on the `compose_context` read-handler binding.

use crate::read_read_policy::{read_fidelity, read_provenance_floor};
use crate::read_retrieve::{read_curve, read_policy};
use crate::read_tools::{opt_usize, str_list, time_axis};
use crate::runtime::McpState;
use crate::write_tools::{opt_bool, opt_str};
use clio_retrieve::{ComposePack, ComposeRequest, Composer, DEFAULT_BUDGET_TOKENS, PersonaEntry};
use clio_types::{AmError, OpContext};
use serde_json::{Value, json};

/// `compose_context(query?, domains?, budget_tokens)`: bounded injection pack.
///
/// The persona channel is assembled from `persona_get` under the persona budget
/// and always emitted; the memory section stays inside the remaining budget.
/// Explicit calls never consult the gate. The `fidelity` argument picks which
/// half each memory hit contributes and is resolved by
/// [`read_fidelity`](crate::read_read_policy::read_fidelity); which form a hit
/// then takes and how it is marked are `clio-retrieve`'s. As with `retrieve`,
/// the published schema declares no timestamp argument, so the engine clock is
/// never read from the call; the persona budget keeps its own pre-phase clock
/// resolution.
#[inline(never)]
pub(crate) fn compose_context(state: &McpState, args: &Value) -> Result<Value, AmError> {
    compose_context_at(state, args, None)
}

/// The `compose_context` binding with the engine clock supplied by the caller:
/// `now` becomes `ComposeRequest.now`, the fixed clock the memory section's
/// retention curve reads, while every other control binds exactly as the
/// published tool does.
pub(crate) fn compose_context_at(
    state: &McpState,
    args: &Value,
    now: Option<String>,
) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let timestamp = state.resolve_timestamp(args)?;
    let (recall_scope, duplicate_tolerance_read) = read_policy(state, &ctx, args)?;
    let (retention_curve, retention_floor) = read_curve(state, &ctx);
    // No raw argument: `compose_context` resolves the bank default for its own
    // retrieval and publishes no floor parameter of its own.
    let provenance_floor = read_provenance_floor(state, ctx.bank.as_str(), None)?;
    let fidelity = read_fidelity(state, ctx.bank.as_str(), args.get("fidelity"))?;
    let request = ComposeRequest {
        bank: ctx.bank.as_str().to_owned(),
        query: opt_str(args, "query").map(str::to_owned),
        domains: str_list(args, "domains"),
        budget_tokens: opt_usize(args, "budget_tokens").unwrap_or(DEFAULT_BUDGET_TOKENS),
        persona_entries: persona_entries(state, &ctx, &timestamp)?,
        as_of: opt_str(args, "as_of").map(str::to_owned),
        time_axis: time_axis(args)?,
        expand_graph: opt_bool(args, "expand_graph", false)?,
        now,
        query_anchor: opt_str(args, "query_anchor").map(str::to_owned),
        recall_scope,
        prefer_consolidated: opt_bool(args, "prefer_consolidated", false)?,
        duplicate_tolerance_read,
        retention_curve,
        retention_floor,
        provenance_floor,
        fidelity,
    };
    // Read the queue before the search, as `retrieve` does, so a job that
    // finishes during the search cannot hide the gap.
    let queued = crate::read_pending_warning::queue_warning(&request.bank, state.queued_jobs());
    let composer = Composer::new(std::sync::Arc::clone(&state.retriever));
    let mut pack = composer.compose(&request, None)?;
    pack.warnings.extend(queued);
    let mut value = serde_json::to_value(&pack).expect("serialize compose pack");
    if opt_bool(args, "explain", false)? {
        value["explanation"] = compose_explanation(&pack);
    }
    Ok(value)
}

/// Persona entries assembled under the dedicated persona budget.
#[inline(never)]
fn persona_entries(
    state: &McpState,
    ctx: &OpContext,
    timestamp: &str,
) -> Result<Vec<PersonaEntry>, AmError> {
    let outcome = clio_persona::persona_get(&clio_persona::PersonaGetArgs {
        store: &*state.persona,
        ctx,
        budget_tokens: clio_persona::DEFAULT_PERSONA_TOKEN_BUDGET,
        timestamp,
    })?;
    Ok(
        clio_persona::budget::persona_pack_entries(&outcome.document)
            .into_iter()
            .map(|e| PersonaEntry {
                key: e.key,
                text: e.text,
                score: e.score,
            })
            .collect(),
    )
}

/// PII-safe compose trace: section budget accounting only.
///
/// An inert dedup report is omitted, so a plain call's trace keeps the
/// pre-scope shape.
#[inline(never)]
fn compose_explanation(pack: &ComposePack) -> Value {
    let mut explanation = json!({
        "persona_budget_tokens": pack.persona_budget_tokens,
        "memory_budget_tokens": pack.memory_budget_tokens,
        "total_tokens": pack.total_tokens,
        "retrieval_ran": pack.retrieval_ran,
        "truncated_ids": pack.truncated_ids,
        "warnings": pack.warnings
    });
    if !pack.dedup.is_inert() {
        explanation["dedup"] = serde_json::to_value(&pack.dedup).expect("serialize dedup report");
    }
    explanation
}

#[cfg(test)]
#[path = "read_compose_tests.rs"]
mod read_compose_tests;
