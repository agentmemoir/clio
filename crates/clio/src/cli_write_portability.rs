// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `clio` JSON-portability write commands
//! `export`, `import`, and `erase`, decoded into their gated MCP tools with a
//! `--dry-run` no-write preview for erasure, and for the `compliance
//! review-export` binding that runs the in-process `review_export` tool.
//!
//! ## Owns
//! - Flag decoding for these portability verbs into MCP tool arguments (1:1 with
//!   the published `inputSchema`)
//! - The `erase` confirmation gate call and the irreversibility dry-run preview
//! - The `compliance review-export` runner: store open, argument build, and the
//!   in-process `review_export` dispatch
//! - The `export` human text view; `erase` renders through
//!   `compliance_request_cli::render_request`, and `import` renders through
//!   `cli_write_portability_import_render`
//!
//! ## Does not own
//! - The write engine, parsing, and in-process call bridge (see `cli_write`)
//! - The `import` human text view (see `cli_write_portability_import_render`)
//! - The confirmation decision itself (see `cli_confirm`)
//! - Bundle, import, and erasure semantics; the in-process tools own behavior
//!   (see `clio-compliance`)
//!
//! ## Boundary
//!
//! Changes to these commands' flags or arguments should normally require changes
//! here. Changes to the write engine or bundle semantics should not.
//!
//! Keep this module focused on the portability write commands.

use crate::cli_args::{FlagSpec, ParsedArgs};
use crate::cli_error::{CliError, EXIT_OK};
use crate::cli_output::OutputMode;
use crate::cli_read::{
    CliIo, MAX_PAGE_LIMIT, add_requested_limit, base_args, emit, fail, flag, lowered_note,
    page_bounds, require_flags, required_flags, validate_choice,
};
use crate::cli_write_group::{Refusal, WriteCall, WriteGroup};
use serde_json::{Map, Value, json};
use std::process::ExitCode;

/// The JSON-portability write commands.
pub(crate) struct PortabilityWriteGroup;

impl WriteGroup for PortabilityWriteGroup {
    fn verbs(&self) -> &'static [&'static str] {
        &["export", "import", "erase"]
    }

    // The registry record owns each verb's accepted set, so the parser and the
    // usage line cannot disagree; a name with no record accepts only the globals.
    fn spec(&self, verb: &str) -> FlagSpec {
        match crate::cli_command_registry::find(verb) {
            Some(record) => record.parser_spec(),
            None => FlagSpec::new(&[], &[]),
        }
    }

    fn build(&self, verb: &str, parsed: &ParsedArgs) -> Result<WriteCall, CliError> {
        match verb {
            "export" => export_call(parsed),
            "import" => import_call(parsed),
            _ => erase_call(parsed),
        }
    }

    fn render(&self, verb: &str, payload: &Value, _palette: crate::cli_style::Palette) -> String {
        match verb {
            "export" => render_export(payload),
            "import" => crate::cli_write_portability_import_render::render_import(payload),
            // The erase handler returns the request report; render it through
            // the same separated request fields the request verbs use.
            _ => crate::compliance_request_cli::render_request(payload),
        }
    }

    fn mutates(&self, verb: &str) -> bool {
        // Only `import` enqueues index work: a one-shot process must drain the
        // index so restored items are searchable before the process exits.
        // Export writes outside the store and erasure destroys content.
        verb == "import"
    }

    fn refusal(&self, _verb: &str, _payload: &Value) -> Option<Refusal> {
        // These payloads carry no admission decision.
        None
    }
}

/// `export --out FILE [--content-mode M] [--readable-export-opt-in B]
/// [--recipient B64] [--category C] [--time-start TS]
/// [--time-end TS] [--include-archived B] [--include-discarded B]` → `export`:
/// one bundle file plus its completeness manifest. The tool refuses
/// unprivileged actors (`--actor harness|system`); the CLI passes `--actor`
/// through so the gate stays inside the in-process tool.
fn export_call(parsed: &ParsedArgs) -> Result<WriteCall, CliError> {
    require_flags(parsed, "export", required_flags("export"))?;
    let destination = flag(parsed, "out");
    let mut args = base_args(parsed);
    args.insert("destination".into(), Value::from(destination));
    if let Some(mode) = parsed.value("content-mode") {
        let mode = validate_choice(
            "content-mode",
            mode,
            &["dsar_plaintext", "ciphertext_backup"],
        )?;
        args.insert("content_mode".into(), Value::from(mode));
    }
    for (flag, key) in [
        ("category", "category"),
        ("time-start", "time_start"),
        ("time-end", "time_end"),
    ] {
        if let Some(value) = parsed.value(flag) {
            let value = if flag == "category" {
                validate_choice(flag, value, clio_types::SemanticCategory::WIRE)?
            } else {
                value
            };
            args.insert(key.into(), Value::from(value));
        }
    }
    include_flag(
        parsed,
        "readable-export-opt-in",
        "readable_export_opt_in",
        &mut args,
    )?;
    if let Some(recipient) = parsed.value("recipient") {
        args.insert("recipient".into(), Value::from(recipient));
    }
    include_flag(parsed, "include-archived", "include_archived", &mut args)?;
    include_flag(parsed, "include-discarded", "include_discarded", &mut args)?;
    if let Some(subject) = parsed.value("subject") {
        args.insert("subject_id".into(), Value::from(subject));
    }
    Ok(WriteCall::Tool {
        tool: "export",
        args: Value::Object(args),
    })
}

/// Decode `--include-archived`/`--include-discarded`: `true`|`false` validated
/// fail-closed and mapped onto the tool's boolean argument (default true).
fn include_flag(
    parsed: &ParsedArgs,
    flag: &str,
    key: &str,
    args: &mut Map<String, Value>,
) -> Result<(), CliError> {
    if let Some(raw) = parsed.value(flag) {
        let value = validate_choice(flag, raw, &["true", "false"])?;
        args.insert(key.into(), Value::Bool(value == "true"));
    }
    Ok(())
}

/// `import --source FILE [--dry-run] [--force --reason R]` → `import`:
/// manifest-validated, idempotent restore into `--bank`. `--force` without
/// `--reason` is rejected inside the tool.
fn import_call(parsed: &ParsedArgs) -> Result<WriteCall, CliError> {
    require_flags(parsed, "import", required_flags("import"))?;
    let source = flag(parsed, "source");
    let mut args = base_args(parsed);
    args.insert("source".into(), Value::from(source));
    if parsed.has("dry-run") {
        args.insert("dry_run".into(), Value::Bool(true));
    }
    if parsed.has("force") {
        args.insert("force".into(), Value::Bool(true));
    }
    if let Some(reason) = parsed.value("reason") {
        args.insert("reason".into(), Value::from(reason));
    }
    Ok(WriteCall::Tool {
        tool: "import",
        args: Value::Object(args),
    })
}

/// What a confirmed erasure removes besides the content of its subject.
const BANK_WIDE_EFFECT: &str =
    "remove every persona and attribute row of the bank, whoever they describe";

/// `erase --subject S --basis B --request R [--reason-code C]
/// [--allow-unknown-subject] --confirm` →
/// `erase_request`: verified compliance crypto-shred. `--dry-run` previews the
/// irreversibility with zero writes; the confirm gate refuses without
/// `--confirm` (exit 2). Erasure is never `discard` and never hygiene cleanup.
fn erase_call(parsed: &ParsedArgs) -> Result<WriteCall, CliError> {
    require_flags(parsed, "erase", required_flags("erase"))?;
    let subject = flag(parsed, "subject");
    let basis = flag(parsed, "basis");
    let request = flag(parsed, "request");
    let allow_unknown = parsed.has("allow-unknown-subject");
    if parsed.has("dry-run") {
        let unknown = if allow_unknown {
            "--allow-unknown-subject is set, so those rows are removed too"
        } else {
            "those rows stay unless --allow-unknown-subject is set"
        };
        return Ok(WriteCall::Preview {
            payload: json!({
                "dry_run": true,
                "operation": "erase",
                "irreversible": true,
                "subject": subject,
                "would": "destroy the subject's DEK and write content-free tombstones",
                "bank_wide_effect": BANK_WIDE_EFFECT,
                "unknown_subject_effect": unknown,
            }),
            text: format!(
                "dry-run: would erase subject {subject}\n  \
                 effect: destroy the subject's DEK and write content-free tombstones\n  \
                 bank-wide effect: {BANK_WIDE_EFFECT}\n  \
                 subject id that owns nothing in the bank: {unknown}\n  \
                 warning: compliance erasure is IRREVERSIBLE and is distinct from `discard` \
                 and from hygiene cleanup (hygiene never aliases erasure)\n  \
                 pass --confirm to apply"
            ),
        });
    }
    crate::cli_confirm::require_confirm("erase", parsed)?;
    let mut args = base_args(parsed);
    args.insert("subject_id".into(), Value::from(subject));
    args.insert("legal_basis".into(), Value::from(basis));
    args.insert("request_id".into(), Value::from(request));
    if let Some(reason_code) = parsed.value("reason-code") {
        args.insert("reason_code".into(), Value::from(reason_code));
    }
    args.insert("confirm".into(), Value::Bool(true));
    if allow_unknown {
        args.insert("allow_unknown_subject".into(), Value::Bool(true));
    }
    Ok(WriteCall::Tool {
        tool: "erase_request",
        args: Value::Object(args),
    })
}

fn render_export(payload: &Value) -> String {
    let manifest = payload.get("manifest").unwrap_or(&Value::Null);
    let destination = payload
        .get("destination")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let mode = manifest
        .get("content_mode")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let complete = manifest
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let entities = manifest
        .get("counts_by_type")
        .and_then(Value::as_array)
        .map_or(0, |counts| {
            counts
                .iter()
                .filter_map(|entry| entry.get(1).and_then(Value::as_u64))
                .sum()
        });
    let sha = manifest
        .get("content_sha256")
        .and_then(Value::as_str)
        .unwrap_or("");
    format!(
        "export wrote {destination} (content_mode={mode}, complete={complete}, \
         entities={entities}, sha256={}…)",
        sha.get(..12).unwrap_or(sha)
    )
}

/// Run `clio compliance review-export`: parse the record's flags and export the
/// ordered content-free local review events to `--out` under destination
/// custody, through the in-process `review_export` tool.
///
/// The write itself — destination custody, the per-call action id, and the
/// product staging directory — lives inside the tool, so the CLI and the MCP
/// surface share one writer.
pub(crate) fn run_review_export(
    io: &mut CliIo,
    fallback: OutputMode,
    tokens: Vec<String>,
) -> ExitCode {
    let parsed = match crate::cli_args::parse(&review_export_spec(), tokens)
        .map_err(|error| crate::cli_error::with_help_hint(error, "compliance review-export"))
    {
        Ok(parsed) => parsed,
        Err(error) => return fail(io, fallback, &error),
    };
    let mode = match crate::cli_output::resolve_output(parsed.value("output"), io.is_tty) {
        Ok(mode) => mode,
        Err(error) => return fail(io, fallback, &error),
    };
    if let Err(error) = require_flags(
        &parsed,
        "compliance review-export",
        required_flags("compliance review-export"),
    ) {
        return fail(io, mode, &error);
    }
    if let Err(error) = crate::runtime_cli::no_positionals(&parsed) {
        return fail(io, mode, &error);
    }
    let destination = flag(&parsed, "out").to_owned();
    match review_export_write(io, &parsed) {
        Ok(()) => {
            let mut payload = json!({"ok": true, "destination": destination});
            add_requested_limit(&mut payload, &parsed);
            let note = lowered_note(&payload, MAX_PAGE_LIMIT);
            emit(
                io,
                mode,
                &payload,
                &format!("review export wrote {destination}{note}"),
            );
            ExitCode::from(EXIT_OK)
        }
        Err(error) => fail(io, mode, &error),
    }
}

/// The flags `compliance review-export` accepts: the record's own parser spec,
/// so the accepted flags and the usage text cannot drift.
fn review_export_spec() -> FlagSpec {
    match crate::cli_command_registry::find("compliance review-export") {
        Some(spec) => spec.parser_spec(),
        None => FlagSpec::new(&[], &[]),
    }
}

/// Whether `verb` delivers a bundle, so the engine that opened its state must
/// install the deployment export root before dispatch.
pub(crate) fn writes_bundle(verb: &str) -> bool {
    // Only `export` takes a caller destination this CLI binds; `import` and
    // `erase` read or destroy content and never write a bundle.
    verb == "export"
}

/// Install the deployment export root on a freshly opened, uniquely owned state.
///
/// The root is resolved from the same injected environment lookup the database
/// and key store use, so `CLIO_EXPORT_ROOT` reaches the in-process tool without
/// a second process-environment read; the store open's own resolution would see
/// only the live process environment. Both bundle-writing commands come through
/// here, so the CLI and the MCP surface share one root.
pub(crate) fn install_export_root(
    state: &mut std::sync::Arc<clio_mcp::runtime::McpState>,
    get: &dyn Fn(&str) -> Option<String>,
) {
    let export_root = clio_config::resolve_export_root(
        &get,
        &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
    )
    .path;
    std::sync::Arc::get_mut(state)
        .expect("a freshly opened state is uniquely owned")
        .set_export_root(export_root);
}

/// Open the store and run the in-process `review_export` tool against it.
fn review_export_write(io: &CliIo, parsed: &ParsedArgs) -> Result<(), CliError> {
    let get = |key: &str| (io.env)(key);
    let target =
        crate::db_target::resolve_target(&get, parsed.value("db"), parsed.value("backend"))
            .map_err(CliError::usage)?;
    let options = clio_mcp::runtime::McpOpenOptions {
        backend: target.backend.clone(),
        database_url: target.url.clone(),
        default_bank: "default".to_owned(),
        default_actor: clio_types::Actor::Agent,
        shared_bank_enabled: false,
        kms_path: clio_config::kms_path::resolve_kms_path(&get, &target.backend, &target.url)
            .map_err(|error| CliError::from_am_error(&error))?,
    };
    let mut state = clio_mcp::runtime::McpState::open_one_shot(&options)
        .map_err(|error| CliError::from_am_error(&error))?;
    install_export_root(&mut state, &get);
    let mut args = base_args(parsed);
    args.insert("destination".into(), Value::from(flag(parsed, "out")));
    page_bounds(parsed, &mut args)?;
    if let Some(cursor) = parsed.value("cursor") {
        args.insert("cursor".into(), Value::from(cursor));
    }
    let payload = clio_mcp::write_tools::dispatch_in_scope(
        &state,
        "review_export",
        &Value::Object(args),
        clio_mcp::ToolScope::Bound,
    );
    if payload.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("internal");
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("review export failed");
    Err(CliError::tool_failure(code, message))
}

#[cfg(test)]
#[path = "cli_write_portability_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cli_write_portability_erase_tests.rs"]
mod erase_tests;

#[cfg(test)]
#[path = "cli_write_portability_category_tests.rs"]
mod category_tests;

#[cfg(test)]
#[path = "cli_write_portability_subject_tests.rs"]
mod subject_tests;

#[cfg(test)]
#[path = "cli_write_portability_review_export_tests.rs"]
mod review_export_tests;
