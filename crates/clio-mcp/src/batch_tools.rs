// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `batch` tool: decoding ordered Core
//! write operations, pre-flighting every admission gate, resolving
//! `$ref:<index>.id` references topologically, and committing all staged
//! effects in ONE backend transaction.
//!
//! ## Owns
//! - Batch op decoding, `$ref` substitution, and the per-op report shape
//! - The command-level `bank`/`actor` defaults each operation inherits
//! - The pre-flight (score-without-write) wiring per recognized op tool
//! - The gate that refuses an op tool the active view does not advertise
//!
//! ## Does not own
//! - Gate or admission math (in-process tools own behavior)
//! - The transactional executor (`clio_store::BatchStore`)
//! - Scratchpad/canonical/shared/validate handlers (see `additive_tools`)
//!
//! ## Boundary
//!
//! Changes to batch orchestration or report shape should normally require
//! changes here. Changes to admission or store semantics should not require
//! changes here.
//!
//! Keep this module focused on the atomic batch engine.

use crate::batch_preflight::preflight;
use crate::leaf_attach::attach_leaf;
use crate::runtime::McpState;
use crate::write_tools::{opt_bool, req_str, strict_opt_str, tool_result};
use clio_store::{BatchWrite, MAX_BATCH_OPS};
use clio_types::{AmError, ErrorCode, MemoryItem};
use serde_json::{Map, Value};

/// Recognized mutating Core tools inside `batch`.
const BATCH_TOOLS: [&str; 7] = [
    "store",
    "triple_add",
    "canonical_put",
    "persona_put_stable",
    "task_upsert",
    "failure_record",
    "graph_link",
];

/// One pre-flighted batch operation (scored without writing).
pub(crate) struct Staged {
    /// Staged row-level effects.
    pub(crate) writes: Vec<BatchWrite>,
    /// Durable item id this operation produces (for `$ref` targets).
    pub(crate) id: Option<String>,
    /// Admission score when the op was scored.
    pub(crate) admission_score: Option<f64>,
}

/// `batch(operations, dry_run?)`: atomic multi-mutation of Core write tools,
/// through the advertised view for in-crate tests that name no scope.
#[cfg(test)]
#[must_use]
pub fn batch_tool(state: &McpState, args: &Value) -> Value {
    batch_tool_in_scope(state, args, crate::tools_page::ToolScope::Advertised)
}

/// The same batch tool bounded by `scope`.
#[must_use]
pub(crate) fn batch_tool_in_scope(
    state: &McpState,
    args: &Value,
    scope: crate::tools_page::ToolScope,
) -> Value {
    let task_id = strict_opt_str(args, "task_id");
    tool_result(task_id.and_then(|_| run_batch(state, args, scope)))
}

fn run_batch(
    state: &McpState,
    args: &Value,
    scope: crate::tools_page::ToolScope,
) -> Result<Value, AmError> {
    let ops = args
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "operations array is required"))?;
    if ops.len() > MAX_BATCH_OPS {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("batch exceeds the {MAX_BATCH_OPS}-operation cap"),
        ));
    }
    let dry_run = opt_bool(args, "dry_run", false)?;
    // The catalogue this dispatch is bounded by decides which op tools may run:
    // an advertised view hides what it does not list, while the command line's
    // dispatch serves the whole bound catalogue. It is one scope for the whole
    // batch, resolved before the first operation. A configuration fault reading
    // the advertised view is this tool's own failure, so it travels in-band
    // like every other batch abort.
    let view = match scope {
        crate::tools_page::ToolScope::Advertised => Some(
            crate::tools_page::visible_view(state)
                .map_err(|err| AmError::new(ErrorCode::Internal, err.message))?,
        ),
        crate::tools_page::ToolScope::Bound => None,
    };
    let mut writes: Vec<BatchWrite> = Vec::new();
    let mut resolved: Vec<Option<String>> = Vec::new();
    let mut reports: Vec<Value> = Vec::new();
    let mut created_items: Vec<MemoryItem> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        let tool = req_str(op, "tool")?;
        // One refusal covers both halves: a name this build does not bind, and a
        // name the advertised view does not advertise. The wording and the op
        // index are identical, so a caller cannot tell a hidden tool from a
        // nonexistent one, and the abort keeps this tool's in-band error.
        if !BATCH_TOOLS.contains(&tool) || view.as_ref().is_some_and(|view| !view.advertises(tool))
        {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("operation {index}: unrecognized batch op tool `{tool}`"),
            ));
        }
        let empty = Value::Object(Map::new());
        let raw_params = op.get("params").unwrap_or(&empty);
        let in_batch_ids: Vec<String> = resolved.iter().flatten().cloned().collect();
        let params = substitute_refs(raw_params, &resolved)?;
        // The command-level `bank`/`actor`, and `task_id` for the operations that
        // take one, are defaults; an operation that names its own keeps it. Without this the tool scored
        // each operation against the session defaults and stored the record in
        // the wrong bank under the wrong actor.
        let params = with_command_context(args, tool, &params);
        // The same argument contract as a direct call. An undeclared or blank
        // argument aborts the batch, instead of being dropped and written without it.
        crate::arg_contract::check(tool, &params).map_err(|e| {
            AmError::new(
                e.code,
                format!(
                    "batch aborted at operation {index} (`{tool}`): {}",
                    e.message
                ),
            )
        })?;
        // `created_items` carries the operations before this one, so a repeat of
        // an earlier operation's text fails the duplicate gate instead of both
        // rows committing.
        let staged =
            preflight(state, tool, &params, &in_batch_ids, &created_items).map_err(|e| {
                AmError::new(
                    e.code,
                    format!(
                        "batch aborted at operation {index} (`{tool}`): {}",
                        e.message
                    ),
                )
            })?;
        resolved.push(staged.id.clone());
        // The op's own bank, read before `staged.writes` moves into the batch.
        let op_bank = staged_bank(&staged).map(str::to_owned);
        collect_carriers(tool, &staged.writes, &mut created_items);
        writes.extend(staged.writes);
        let mut report = serde_json::json!({
            "index": index,
            "tool": tool,
            "status": "STAGED",
            "id": staged.id,
            "bank": op_bank,
            "admission_score": staged.admission_score
        });
        crate::arg_contract::warn_ignored_members(tool, &params, &mut report);
        reports.push(report);
        // Carriers staged inside this op attach to the MemTree only after the
        // whole batch commits; pre-flight never mutates the forest.
    }
    if dry_run {
        for report in &mut reports {
            report["status"] = Value::from("WOULD_COMMIT");
        }
        return Ok(serde_json::json!({
            "dry_run": true,
            "written": [],
            "operations": reports
        }));
    }
    state.batch.apply_batch(&writes)?;
    // Attach + publish committed leaves so reads see them immediately.
    for item in &created_items {
        let signal = attach_leaf(state, item)?;
        state.dispatch_maintenance(vec![signal]);
    }
    for report in &mut reports {
        report["status"] = Value::from("COMMITTED");
    }
    let written: Vec<Value> = reports
        .iter()
        .filter_map(|report| {
            let id = report.get("id").and_then(Value::as_str)?;
            let bank = report.get("bank").and_then(Value::as_str)?;
            Some(serde_json::json!({"bank": bank, "id": id}))
        })
        .collect();
    Ok(Value::Object(Map::from_iter([
        ("written".to_owned(), Value::Array(written)),
        ("operations".to_owned(), Value::Array(reports)),
    ])))
}

/// The bank a staged operation writes into, when it writes an item.
///
/// The operation's own bank, not the batch call's: `bank` is a declared
/// per-operation argument, and pre-flight resolves each operation's context
/// separately.
fn staged_bank(staged: &Staged) -> Option<&str> {
    staged
        .writes
        .iter()
        .find_map(BatchWrite::created_item)
        .map(|item| item.bank_id.as_str())
}

/// Apply the batch call's `bank`/`actor`, and its `task_id` for a `store` or
/// `canonical_put`, to one operation as defaults.
///
/// An operation that names its own value keeps it; one that omits it inherits
/// the command-level value, which is what the CLI advertises.
/// A JSON `null` reads as omitted, matching every other argument reader in this
/// crate, so it inherits the command-level value instead of silently resolving
/// to the session default. Other arguments are untouched.
fn with_command_context(batch_args: &Value, tool: &str, params: &Value) -> Value {
    let Value::Object(mut fields) = params.clone() else {
        return params.clone();
    };
    let task_id = matches!(tool, "store" | "canonical_put").then_some("task_id");
    for key in ["bank", "actor"].into_iter().chain(task_id) {
        let named = fields.get(key).is_some_and(|value| !value.is_null());
        if !named && let Some(value) = batch_args.get(key).filter(|value| !value.is_null()) {
            fields.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(fields)
}

/// Record the admitted carriers of each op type for post-commit attach.
#[allow(clippy::match_same_arms)]
fn collect_carriers(tool: &str, writes: &[BatchWrite], out: &mut Vec<MemoryItem>) {
    for write in writes {
        match (tool, write.inner()) {
            ("store", BatchWrite::CreateItem { item, .. })
            | ("canonical_put", BatchWrite::CanonicalPut { item, .. }) => {
                out.push(item.clone());
            }
            ("triple_add", BatchWrite::CommitTriple { item, .. }) => {
                out.push(item.clone());
            }
            ("task_upsert", BatchWrite::CommitTaskUpsert { item, .. })
            | ("failure_record", BatchWrite::CommitFailureRecord { item, .. }) => {
                out.push(item.clone());
            }
            _ => {}
        }
    }
}

/// Resolve `$ref:<index>.id` tokens against earlier staged operations.
fn substitute_refs(params: &Value, resolved: &[Option<String>]) -> Result<Value, AmError> {
    fn walk(value: &Value, resolved: &[Option<String>]) -> Result<Value, AmError> {
        Ok(match value {
            Value::String(s) => Value::String(replace_tokens(s, resolved)?),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|v| walk(v, resolved))
                    .collect::<Result<Vec<_>, AmError>>()?,
            ),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| Ok((k.clone(), walk(v, resolved)?)))
                    .collect::<Result<Map<String, Value>, AmError>>()?,
            ),
            other => other.clone(),
        })
    }
    walk(params, resolved)
}

fn replace_tokens(text: &str, resolved: &[Option<String>]) -> Result<String, AmError> {
    let mut out = text.to_owned();
    for (index, id) in resolved.iter().enumerate() {
        let token = format!("$ref:{index}.id");
        if !text.contains(&token) {
            continue;
        }
        let Some(id) = id else {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "unresolved batch reference `{token}`: operation {index} produced no item id"
                ),
            ));
        };
        out = out.replace(&token, id);
    }
    // Any remaining token shape is a forward or malformed reference.
    if out.contains("$ref:") {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("malformed or forward batch reference in `{out}`"),
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "batch_tools_canonical_tests.rs"]
mod batch_tools_canonical_tests;
#[cfg(test)]
#[path = "batch_tools_record_op_tests.rs"]
mod batch_tools_record_op_tests;
#[cfg(test)]
#[path = "batch_tools_test_support_tests.rs"]
mod batch_tools_test_support_tests;
#[cfg(test)]
#[path = "batch_tools_tests.rs"]
mod batch_tools_tests;

#[cfg(test)]
#[path = "batch_tools_context_batch_canonical_tests.rs"]
mod batch_tools_context_batch_canonical_tests;

#[cfg(test)]
#[path = "batch_tools_contract_tests.rs"]
mod batch_tools_contract_tests;

#[cfg(test)]
#[path = "batch_tools_command_context_tests.rs"]
mod batch_tools_command_context_tests;

#[cfg(test)]
#[path = "batch_tools_duplicate_tests.rs"]
mod batch_tools_duplicate_tests;

#[cfg(test)]
#[path = "batch_tools_visibility_tests.rs"]
mod batch_tools_visibility_tests;
