// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for external memory provider ingest orchestration
//! (`import_provider`), pagination, credential masking, gating, and
//! external-id idempotency.
//!
//! ## Owns
//! - Mem0 REST API pull client (`/v1/memories/`) with pagination and auth headers
//! - Provider item mapping: `provider:<id>` provenance, `belief`/`third_party` defaults
//! - Dry-run reporting (zero writes) matching JSON `ImportReport`
//! - External-id idempotency (repeat pulls skip already-admitted items)
//! - In-batch deduplication parity: repeated external ids report `would_skip`
//!   in dry runs exactly as the live path skips them after the first write
//!
//! ## Does not own
//! - MCP argument decoding or routing (`portability_tools.rs`)
//! - Which fetch a page takes and its retries (`provider_http`)
//! - Gated admission decision logic (`clio-admission`)
//! - Durable storage SQL (`clio-store`)
//!
//! ## Boundary
//!
//! Changes to provider ingest mapping, pagination, or provider adapter logic
//! should normally require changes here. Changes to MCP tool schema or transport
//! should not require changes here.
//!
//! Keep this module focused on provider memory ingest.

use std::collections::HashSet;
use std::sync::Arc;

use clio_admission::AdmissionPolicy;
use clio_admission::gated::{GateRequest, gated_create_raw};
use clio_admission::is_exact_duplicate_reason;
use clio_compliance::ImportReport;
use clio_config::secret::scrub_inline_secrets;
use clio_store::is_erased_content;
use clio_types::{
    AmError, EpistemicKind, ErrorCode, ItemKind, MemoryItem, OpContext, SemanticCategory,
    SourceType,
};
use serde_json::{Value, json};

use crate::provider_http::fetch_with_retry;
use crate::runtime::{McpState, StderrSinks, StoreSignals};
use crate::write_tools::{admission_policy, opt_bool, opt_str};

const DEFAULT_MEM0_BASE_URL: &str = "https://api.mem0.ai/v1";
const DEFAULT_PAGE_SIZE: u64 = 50;
const DEFAULT_MAX_ITEMS: u64 = 500;

/// The environment the credential fallback reads, as a seam a test can supply.
pub(crate) type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

enum ItemOutcome {
    Created,
    /// The bank holds the item, with a note when an erasure took its content.
    Skipped(Option<String>),
    SkippedDuplicate(String),
    Rejected(Option<String>),
}

/// Import memories from Mem0 end-to-end: pull, credential masking, dry-run
/// reporting, gating, `provider:<id>` provenance, and external-id idempotency.
pub(crate) fn import_provider_mem0(state: &McpState, args: &Value) -> Result<Value, AmError> {
    import_mem0(state, args, &|k| std::env::var(k).ok())
}

pub(crate) fn import_mem0(
    state: &McpState,
    args: &Value,
    env: EnvLookup<'_>,
) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let ts = state.resolve_timestamp(args)?;
    let dry_run = opt_bool(args, "dry_run", false)?;
    let options = args.get("options").unwrap_or(&Value::Null);

    let base_url =
        crate::provider_destination::checked_base_url(state, options, DEFAULT_MEM0_BASE_URL)?;
    let (sanctioned, env) = crate::provider_destination::key_scope(state, base_url, env);
    let user_id = opt_str(options, "user_id");
    let agent_id = opt_str(options, "agent_id");
    let page_size = options
        .get("page_size")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .max(1);
    let max_items = options
        .get("max_items")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_MAX_ITEMS)
        .max(1);

    let auth_header = crate::provider_credentials::authorization(args, &env, sanctioned)?;

    let policy = admission_policy(state, ctx.bank.as_str());
    let signals = StoreSignals::new(Arc::clone(&state.store), Arc::clone(&state.index));

    let mut would_create = 0usize;
    let (mut would_skip, mut would_skip_duplicate, mut would_reject) = (0usize, 0usize, 0usize);
    let mut rejection_samples = Vec::new();
    let mut notes = Vec::new();

    let mut page = 1u64;
    let mut total_seen = 0u64;
    let mut seen_external_ids: HashSet<String> = HashSet::new();

    loop {
        let url = build_mem0_url(base_url, page, page_size, user_id, agent_id);
        let resp = fetch_with_retry(state, &url, auth_header.as_deref())?;
        let items = parse_mem0_items(&resp)?;
        if items.is_empty() {
            break;
        }

        let page_count = items.len() as u64;
        for raw in &items {
            if total_seen >= max_items {
                notes.push(format!("reached max_items cap of {max_items}"));
                break;
            }
            total_seen += 1;

            match process_mem0_item(
                state,
                raw,
                options,
                &ctx,
                &ts,
                &policy,
                &signals,
                dry_run,
                &mut seen_external_ids,
            )? {
                ItemOutcome::Created => would_create += 1,
                ItemOutcome::Skipped(note) => {
                    would_skip += 1;
                    push_note(&mut notes, note);
                }
                ItemOutcome::SkippedDuplicate(reason) => {
                    would_skip_duplicate += 1;
                    push_note(&mut notes, Some(format!("skipped duplicate: {reason}")));
                }
                ItemOutcome::Rejected(reason) => {
                    would_reject += 1;
                    if let Some(r) = reason
                        && rejection_samples.len() < 10
                    {
                        rejection_samples.push(scrub_inline_secrets(&r));
                    }
                }
            }
        }

        if total_seen >= max_items || page_count < page_size {
            break;
        }
        page += 1;
    }

    let report = ImportReport {
        would_create,
        would_skip,
        would_skip_duplicate,
        would_reject,
        would_overwrite: 0,
        // Provider rows are scored item by item, so no entity is skipped for
        // invalid stored content here.
        would_skip_invalid: 0,
        skipped_invalid: Vec::new(),
        // The provider adapter is reached through MCP only, never through the
        // one-shot CLI drain, so it reports no per-item ids.
        created_ids: Vec::new(),
        rejection_samples,
        dry_run,
        applied: !dry_run,
        notes,
    };

    Ok(json!({
        "ok": true,
        "provider": "mem0",
        "credentials_masked": crate::provider_credentials::masked_credentials(args, &env, sanctioned),
        "report": serde_json::to_value(&report).expect("import report serializes"),
        "writes_performed": if dry_run { 0 } else { would_create },
        "bank": ctx.bank.as_str()
    }))
}

/// Add one skip note to the report, which carries nine and says when more exist.
fn push_note(notes: &mut Vec<String>, note: Option<String>) {
    match notes.len() {
        0..9 => notes.extend(note),
        9 if note.is_some() => notes.push("(further notes truncated)".to_owned()),
        _ => {}
    }
}

/// The outcome of an item the bank already holds, or `None` for a new one.
fn skip_stored_item(
    state: &McpState,
    bank: &str,
    item_id: &str,
) -> Result<Option<ItemOutcome>, AmError> {
    match state.store.get_memory_item(bank, item_id) {
        Ok(stored) => Ok(stored.map(|_| ItemOutcome::Skipped(None))),
        Err(err) if is_erased_content(&*state.store, bank, item_id, &err)? => {
            Ok(Some(ItemOutcome::Skipped(Some(format!(
                "item {item_id} skipped: an erasure removed the stored content"
            )))))
        }
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
fn process_mem0_item(
    state: &McpState,
    raw: &Value,
    options: &Value,
    ctx: &OpContext,
    ts: &str,
    policy: &AdmissionPolicy<'_>,
    signals: &StoreSignals,
    dry_run: bool,
    seen_external_ids: &mut HashSet<String>,
) -> Result<ItemOutcome, AmError> {
    let ext_id = match raw.get("id").and_then(Value::as_str) {
        Some(id) if !id.trim().is_empty() => id.trim(),
        _ => {
            return Ok(ItemOutcome::Rejected(Some(
                "missing external item id".into(),
            )));
        }
    };

    let item_id = format!("item-mem0-{ext_id}");
    if seen_external_ids.contains(ext_id) {
        return Ok(ItemOutcome::Skipped(None));
    }
    if let Some(skipped) = skip_stored_item(state, ctx.bank.as_str(), &item_id)? {
        return Ok(skipped);
    }

    let text = raw
        .get("memory")
        .or_else(|| raw.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if text.is_empty() {
        return Ok(ItemOutcome::Rejected(Some(
            "empty memory text content".into(),
        )));
    }

    let cat_str = determine_category(raw, options);
    let category = SemanticCategory::parse(&cat_str).ok();
    let user_id = raw.get("user_id").and_then(Value::as_str);
    let subject_id = user_id.map_or_else(
        || format!("subj-{}", ctx.bank.as_str()),
        |u| format!("subj-mem0-{u}"),
    );

    let item = MemoryItem {
        id: item_id,
        bank_id: ctx.bank.as_str().to_owned(),
        subject_id,
        kind: ItemKind::Semantic,
        category,
        episodic_type: None,
        epistemic_kind: EpistemicKind::Belief,
        source_type: Some(SourceType::ThirdParty),
        confidence: raw.get("confidence").and_then(Value::as_f64),
        admission_score: None,
        source_ref: Some(format!("provider:{ext_id}")),
        snapshot: Some(json!({
            "memory": text,
            "user_id": user_id,
            "categories": raw.get("categories"),
            "metadata": raw.get("metadata"),
        })),
        gist: Some(text.to_owned()),
        valid_from: ts.to_owned(),
        valid_until: None,
        tx_from: ts.to_owned(),
        tx_until: None,
        created_at: ts.to_owned(),
        updated_at: ts.to_owned(),
        context: None,
    };

    let decision = gated_create_raw(
        &GateRequest {
            item: &item,
            ctx,
            policy: policy.clone(),
            sink: &StderrSinks,
            timestamp: ts,
        },
        "semantic",
        &cat_str,
        signals,
        &mut |admitted: &MemoryItem| {
            if !dry_run {
                state
                    .store
                    .create_memory_item(admitted, ctx.actor.as_str())?;
            }
            Ok(())
        },
    )?;

    if decision.pass {
        seen_external_ids.insert(ext_id.to_owned());
        Ok(ItemOutcome::Created)
    } else if decision
        .rejection_reason
        .as_deref()
        .is_some_and(is_exact_duplicate_reason)
    {
        Ok(ItemOutcome::SkippedDuplicate(
            decision.rejection_reason.unwrap_or_default(),
        ))
    } else {
        Ok(ItemOutcome::Rejected(decision.rejection_reason))
    }
}

#[cfg(test)]
#[path = "provider_adapter_query_tests.rs"]
mod provider_adapter_query_tests;

fn build_mem0_url(
    base: &str,
    page: u64,
    page_size: u64,
    user_id: Option<&str>,
    agent_id: Option<&str>,
) -> String {
    let trimmed = base.trim_end_matches('/');
    let path = if trimmed.ends_with("/v1") {
        format!("{trimmed}/memories/")
    } else if trimmed.contains("/memories") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/v1/memories/")
    };
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut url = format!("{path}{sep}page={page}&page_size={page_size}");
    if let Some(u) = user_id {
        url.push_str("&user_id=");
        url.push_str(&percent_encode(u));
    }
    if let Some(a) = agent_id {
        url.push_str("&agent_id=");
        url.push_str(&percent_encode(a));
    }
    url
}

/// Percent-encode `value` for a query component: every byte outside the RFC 3986
/// unreserved set is written as `%XX`, so a value cannot add a parameter.
fn percent_encode(value: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn parse_mem0_items(resp: &Value) -> Result<Vec<Value>, AmError> {
    if let Some(arr) = resp.as_array() {
        return Ok(arr.clone());
    }
    if let Some(obj) = resp.as_object() {
        for key in ["results", "data", "memories", "items"] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                return Ok(arr.clone());
            }
        }
    }
    Err(AmError::new(
        ErrorCode::Internal,
        "invalid provider response: expected JSON array of memories",
    ))
}

fn determine_category(raw: &Value, options: &Value) -> String {
    if let Some(cat) = opt_str(options, "category") {
        return cat.to_owned();
    }
    if let Some(cat) = opt_str(raw, "category") {
        return cat.to_owned();
    }
    if let Some(cats) = raw.get("categories").and_then(Value::as_array) {
        for c in cats {
            if let Some(s) = c.as_str() {
                let lower = s.to_ascii_lowercase();
                if lower.contains("task") {
                    return "task_spec".to_owned();
                }
                if lower.contains("schema") {
                    return "schema".to_owned();
                }
                if lower.contains("tool") {
                    return "tool_config".to_owned();
                }
                if lower.contains("constraint") {
                    return "output_constraint".to_owned();
                }
                if lower.contains("persona")
                    || lower.contains("preference")
                    || lower.contains("profile")
                {
                    return "persona".to_owned();
                }
            }
        }
    }
    "persona".to_owned()
}

#[cfg(test)]
#[path = "provider_adapter_tests.rs"]
mod provider_adapter_tests;

#[cfg(test)]
#[path = "provider_adapter_erased_tests.rs"]
mod provider_adapter_erased_tests;

#[cfg(test)]
#[path = "provider_adapter_edge_tests.rs"]
mod provider_adapter_edge_tests;

#[cfg(test)]
#[path = "provider_adapter_destination_tests.rs"]
mod provider_adapter_destination_tests;
