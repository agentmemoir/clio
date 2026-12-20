// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for MCP argument decoding and result shaping for
//! the JSON portability tools (`export`, `import`), the `review_export`
//! content-free review-file export, and the `import_provider` first-release
//! stub.
//!
//! ## Owns
//! - `export` / `import` argument decoding into `clio-compliance` calls
//! - `review_export` argument decoding into the review file-export writer
//! - `import_provider` routing (Mem0 adapter or non-writing stub)
//!
//! ## Does not own
//! - Bundle semantics, gating, or manifest math (`clio-compliance`)
//! - Admission scoring (clio-admission owns the policy; this module only binds)
//!
//! ## Boundary
//!
//! Changes to tool argument shapes or result payloads should normally require
//! changes here. Changes to bundle or import behavior should not require
//! changes here.
//!
//! Keep this module focused on MCP portability dispatch.

use crate::read_tools::opt_usize;
use crate::runtime::{McpState, StderrSinks, StoreSignals};
use crate::write_tools::{
    admission_policy, opt_bool, opt_str, req_str, strict_opt_str, validate_time_bound,
};
use clio_compliance::{
    BindingControls, DEFAULT_REVIEW_LIMIT, DeliverySpec, ExportContentMode, ExportFilter,
    ImportArgs, LocalReviewQuery, import as import_bundle,
};
use clio_types::AmError;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Calls served so far, so two exports in one process never share an action id.
static EXPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Review-export calls served so far, so two review exports in one process never
/// share an action id.
static REVIEW_EXPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Route a portability tool name to its handler (raw result).
#[inline(never)]
pub(crate) fn dispatch_inner(state: &McpState, name: &str, args: &Value) -> Result<Value, AmError> {
    match name {
        "export" => export_tool(state, args),
        "review_export" => review_export_tool(state, args),
        "import" => import_tool(state, args),
        "import_provider" => import_provider_tool(state, args),
        other => Err(AmError::not_implemented(other)),
    }
}

/// `export(destination, filter?, content_mode?, subject_id?,
/// readable_export_opt_in?, recipient?)`: one bundle file plus manifest, written
/// through the durable destination-custody boundary. The default content mode is
/// the opaque ciphertext backup; a readable export needs the explicit opt-in and
/// an X25519 recipient public key it is sealed to. The manifest checksum covers
/// the opened bundle, while the custody row records the digest of the delivered
/// file.
#[inline(never)]
fn export_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let destination = crate::export_destination::confine_export_destination(
        &state.export_root,
        state.export_root_trusted,
        req_str(args, "destination")?,
    )?;
    let destination = destination.to_string_lossy().into_owned();
    let ts = state.resolve_timestamp(args)?;
    let category = strict_opt_str(args, "category")?.map(str::to_owned);
    if let Some(category) = category.as_deref() {
        clio_types::SemanticCategory::parse(category)?;
    }
    let time_start = strict_opt_str(args, "time_start")?;
    if let Some(value) = time_start {
        validate_time_bound("time_start", value)?;
    }
    let time_end = strict_opt_str(args, "time_end")?;
    if let Some(value) = time_end {
        validate_time_bound("time_end", value)?;
    }
    let subject_id = strict_opt_str(args, "subject_id")?;
    let filter = ExportFilter {
        category,
        time_start: time_start.map(str::to_owned),
        time_end: time_end.map(str::to_owned),
        include_archived: opt_bool(args, "include_archived", true)?,
        include_discarded: opt_bool(args, "include_discarded", true)?,
        subject_id: subject_id.map(str::to_owned),
    };
    let content_mode = ExportContentMode::parse(opt_str(args, "content_mode"))?;
    let readable_export_opt_in = opt_bool(args, "readable_export_opt_in", false)?;
    let recipient = opt_str(args, "recipient").map(str::to_owned);
    let controls = clio_compliance::BindingControls {
        copy_controls_accepted: true,
        ..clio_compliance::BindingControls::default()
    };
    let action_id = format!(
        "export-{}-{}",
        std::process::id(),
        EXPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let staging_dir = clio_compliance::unique_staging_dir("clio-export-staging");
    let facts = state
        .inventory_measured
        .then(|| state.inventory_facts.as_ref());
    let outcome = clio_compliance::export(&clio_compliance::ExportArgs {
        store: &*state.store,
        compliance: &*state.compliance,
        persona: &*state.persona,
        history: &*state.history,
        belief: &*state.belief,
        ctx: &ctx,
        destination: &destination,
        filter,
        content_mode,
        timestamp: &ts,
        subject_id,
        facts,
        backend: Some(state.inventory_backend),
        readable_export_opt_in,
        recipient,
        delivery: Some(clio_compliance::ExportDelivery {
            events: &*state.events,
            custody: &*state.custody,
            controls: &controls,
            action_id: &action_id,
            staging_dir: &staging_dir,
            root: Some(&state.export_root),
            custody_owner: "clio",
            required_action: "delivery",
        }),
    })?;
    let manifest =
        serde_json::to_value(&outcome.manifest).expect("completeness manifest serializes");
    Ok(json!({
        "ok": true,
        "destination": outcome.destination,
        "content_mode": outcome.content_mode.as_str(),
        "manifest": manifest
    }))
}

/// `review_export(destination, limit?, cursor?)`: one content-free file of the
/// ordered local review events (sequence, action id, state), written through the
/// durable destination-custody boundary. Requires a harness or system actor and
/// refuses to overwrite an existing destination.
#[inline(never)]
fn review_export_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let destination = crate::export_destination::confine_export_destination(
        &state.export_root,
        state.export_root_trusted,
        req_str(args, "destination")?,
    )?;
    let now = state.resolve_timestamp(args)?;
    let query = LocalReviewQuery {
        limit: opt_usize(args, "limit").unwrap_or(DEFAULT_REVIEW_LIMIT),
        cursor: strict_opt_str(args, "cursor")?.map(str::to_owned),
        request_id: None,
    };
    let controls = BindingControls {
        copy_controls_accepted: true,
        ..BindingControls::default()
    };
    let action_id = format!(
        "review-export-{}-{}",
        std::process::id(),
        REVIEW_EXPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let staging_dir = clio_compliance::unique_staging_dir("clio-review-staging");
    let spec = DeliverySpec {
        action_id: &action_id,
        destination: &destination,
        staging_dir: &staging_dir,
        root: Some(&state.export_root),
        custody_owner: "clio",
        required_action: "delivery",
        now: &now,
        readable_opt_in: false,
    };
    clio_compliance::write_review_export(
        &ctx,
        &*state.events,
        &*state.custody,
        &query,
        &controls,
        &spec,
    )?;
    Ok(json!({
        "ok": true,
        "destination": destination.to_string_lossy()
    }))
}

/// `import(source, dry_run?, force?, reason?)`: manifest-validated, idempotent,
/// admission-gated restore of a bundle inside the export root.
#[inline(never)]
fn import_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    state.authorize_admin()?;
    let ctx = state.resolve_ctx(args)?;
    let ts = state.resolve_timestamp(args)?;
    // The source is a local file read on the server's behalf, so it is held to
    // the same deployment-owned root an export writes into.
    let source = crate::import_source::confine_import_source(
        &state.export_root,
        state.export_root_trusted,
        req_str(args, "source")?,
    )?;
    let source = source.to_string_lossy();
    let signals = StoreSignals::new(Arc::clone(&state.store), Arc::clone(&state.index));
    let i_args = ImportArgs {
        store: &*state.store,
        batch: &*state.batch,
        persona: &*state.persona,
        history: &*state.history,
        belief: &*state.belief,
        ctx: &ctx,
        source: &source,
        dry_run: opt_bool(args, "dry_run", false)?,
        force: opt_bool(args, "force", false)?,
        reason: opt_str(args, "reason"),
        policy: admission_policy(state, ctx.bank.as_str()),
        signals: &signals,
        sink: &StderrSinks,
        belief_signals: &signals,
        timestamp: &ts,
    };
    let report = import_bundle(&i_args)?;
    let written: Vec<Value> = report
        .created_ids
        .iter()
        .map(|id| json!({"bank": ctx.bank.as_str(), "id": id}))
        .collect();
    Ok(json!({
        "ok": true,
        "written": written,
        "report": serde_json::to_value(&report).expect("import report serializes")
    }))
}

/// `import_provider(provider, credentials?, options?, dry_run?)`: routes
/// Mem0 to the real provider adapter; unimplemented providers return the
/// non-writing stub with `PROVIDER_IMPORT_UNSUPPORTED`.
#[inline(never)]
fn import_provider_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    state.authorize_admin()?;
    let provider = req_str(args, "provider")?;
    match provider {
        "mem0" => crate::provider_adapter::import_provider_mem0(state, args),
        _ => import_provider_stub(state, args),
    }
}

/// First-release `import_provider` stub (carve-out): no provider
/// adapters ship yet, so the tool exists, never writes, and reports the
/// structured unsupported code. Credential parameters are accepted only to
/// validate masking and are never logged or written.
#[inline(never)]
fn import_provider_stub(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let _provider = req_str(args, "provider")?;
    Ok(json!({
        "ok": false,
        "code": "PROVIDER_IMPORT_UNSUPPORTED",
        "message": "provider ingest adapters are not available in this release; \
                    use JSON export/import bundles instead",
        "credentials_masked": masked_credentials(args),
        "writes_performed": 0,
        "bank": state.default_bank
    }))
}

/// The stub's `credentials_masked` value for `args`, routed through the
/// credential module rather than the general JSON masker: a bare-string
/// credential is the secret itself, and the general walk only rewrites object
/// members.
pub(crate) fn masked_credentials(args: &Value) -> Value {
    args.get("credentials").map_or(
        Value::Null,
        crate::provider_credentials::masked_credential_value,
    )
}

#[cfg(test)]
#[path = "portability_tools_tests.rs"]
mod portability_tools_tests;

#[cfg(test)]
#[path = "portability_tools_readable_tests.rs"]
mod portability_tools_readable_tests;

#[cfg(test)]
#[path = "portability_tools_import_tests.rs"]
mod portability_tools_import_tests;
