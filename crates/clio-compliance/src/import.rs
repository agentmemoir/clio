// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the manifest-validated, idempotent,
//! admission-gated JSON import of a portable export bundle:
//! checksum-before-write verification, per-entity planning, and the chunked
//! batch commit.
//!
//! ## Owns
//! - `ImportArgs` / `ImportReport` and the `import` entrypoint
//! - Validation ordering: bank/timestamp, format identity, checksums, force reason
//! - Idempotency planning classification (skip / create / overwrite / reject)
//! - Chunked `apply_batch` commit (≤ `MAX_BATCH_OPS` per transaction)
//!
//! ## Does not own
//! - The bundle file contract (`bundle.rs`)
//! - Admission scoring, `belief_observe` gating, or batch executor SQL
//! - MCP argument decoding (`clio-mcp`)
//!
//! ## Boundary
//!
//! Changes to import ordering, gating, or report shape should normally require
//! changes here. Changes to bundle layout or storage SQL should not require
//! changes here.
//!
//! Keep this module focused on import orchestration.

#[path = "import_apply.rs"]
mod import_apply;
#[path = "import_item_tasks.rs"]
mod import_item_tasks;
#[path = "import_rows.rs"]
mod import_rows;

use std::io::Read;

use clio_store::MAX_BATCH_OPS;
use clio_types::{AmError, ErrorCode, MAX_BODY_VALUES, json_value_bound};
use serde::{Deserialize, Serialize};

use crate::bundle::{self, ParsedBundle};
use import_apply::Planner;

/// Largest bundle source this build reads. A bundle carried in an HTTP body
/// meets the same cap, so the file and wire paths accept one payload size.
const MAX_BUNDLE_BYTES: u64 = 10 * 1024 * 1024;

/// Inputs for the JSON bundle import.
pub struct ImportArgs<'a> {
    /// Memory repository (items, triples, assoc edges, opaque envelopes).
    pub store: &'a dyn clio_store::Store,
    /// Atomic batch commit boundary (staged creates).
    pub batch: &'a dyn clio_store::BatchStore,
    /// Persona repository (stable entries, preferences).
    pub persona: &'a dyn clio_store::PersonaStore,
    /// Task/failure history repository.
    pub history: &'a dyn clio_store::HistoryStore,
    /// Belief repository (identity resolution + trajectory appends).
    pub belief: &'a dyn clio_store::BeliefStore,
    /// Bank / actor context; every entity restores into `ctx.bank`.
    pub ctx: &'a clio_types::OpContext,
    /// Source bundle file path.
    pub source: &'a str,
    /// When true, plan and report without any write.
    pub dry_run: bool,
    /// When true, restore over differing existing rows (requires `reason`).
    pub force: bool,
    /// Required non-empty audit reason when `force` is true.
    pub reason: Option<&'a str>,
    /// Admission policy for gated item creates.
    pub policy: clio_admission::AdmissionPolicy<'a>,
    /// Five-factor signal source for item creates.
    pub signals: &'a dyn clio_admission::gated::SignalSource,
    /// Telemetry sink for admission accept/reject events.
    pub sink: &'a dyn clio_admission::gated::EventSink,
    /// Belief create-path signal source (`belief_observe` trait).
    pub belief_signals: &'a dyn clio_belief::BeliefSignalSource,
    /// Caller-supplied event timestamp.
    pub timestamp: &'a str,
}

/// Idempotency report for one import run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// Rows that would be (or were) created.
    pub would_create: usize,
    /// Entities skipped because they already exist identically.
    pub would_skip: usize,
    /// Rows dropped because their text already exists under a different
    /// identity, so the row's id, timestamps, and links were not restored.
    pub would_skip_duplicate: usize,
    /// Entities rejected by admission or the category gate.
    pub would_reject: usize,
    /// Existing entities overwritten under `force`.
    pub would_overwrite: usize,
    /// Entities reported and skipped because their own stored content failed
    /// validation, instead of aborting the whole import.
    pub would_skip_invalid: usize,
    /// One entry per skipped entity (capped at 10).
    pub skipped_invalid: Vec<SkippedInvalid>,
    /// Item ids this run created, in staging order. Empty on a dry run or a run
    /// that created nothing. A caller indexes these so a restored item is
    /// searchable without waiting on the whole index backlog.
    pub created_ids: Vec<String>,
    /// Masked rejection reasons (capped at 10).
    pub rejection_samples: Vec<String>,
    /// Whether this run was a dry run.
    pub dry_run: bool,
    /// True iff a live run reached the batch commit.
    pub applied: bool,
    /// Honest run notes (capped).
    pub notes: Vec<String>,
}

/// One entity an import reported and skipped instead of aborting the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedInvalid {
    /// The entity id in the target bank: the id this run would have written.
    pub id: String,
    /// The stable error code the entity failed with (`out_of_range`, ...).
    pub code: String,
    /// Masked reason, in the same form as `rejection_samples`.
    pub reason: String,
}

/// Manifest-validated, idempotent, admission-gated bundle import.
///
/// Order: read + parse, format identity, checksums before any
/// write, force-reason validation, planning, then commit. Every entity restores
/// into `ctx.bank`; corrupt bundles fail even with `force` or `dry_run`.
///
/// # Errors
/// Read/parse failures, format or checksum mismatches, missing force reason,
/// admission-signal failures, or storage failures.
pub fn import(args: &ImportArgs<'_>) -> Result<ImportReport, AmError> {
    if args.ctx.bank.as_str().is_empty() {
        return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
    }
    if args.timestamp.is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "timestamp is required",
        ));
    }
    let raw = read_bundle_source(args.source, MAX_BUNDLE_BYTES)?;
    // Judged on the bytes, before the parse builds a value tree.
    if json_value_bound(raw.as_bytes()) > MAX_BODY_VALUES {
        return Err(source_too_many_values());
    }
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|_| source_not_json())?;
    let parsed = bundle::parse_bundle(&value)?;
    verify_checksums(&parsed)?;
    if args.force && args.reason.unwrap_or("").trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "force import requires a non-empty reason",
        ));
    }
    let mut planner = Planner::new(args, &parsed.envelope);
    planner.run()?;
    // A live run that stages nothing created and overwrote nothing only re-walked
    // rows the bank already held; say so instead of reporting a silent success.
    if !args.dry_run && planner.staged.is_empty() && planner.create == 0 && planner.overwrite == 0 {
        let (skipped, duplicate, rejected, invalid) = (
            planner.skip,
            planner.skip_duplicate,
            planner.reject,
            planner.skip_invalid,
        );
        planner.note(format!(
            "nothing restored: created 0, overwrote 0, {skipped} skipped, \
             {duplicate} skipped as duplicate, {rejected} rejected, \
             {invalid} skipped as invalid"
        ));
    }
    let staged = std::mem::take(&mut planner.staged);
    let bank = args.ctx.bank.as_str();
    planner.staged = import_item_tasks::with_item_tasks(bank, &parsed.envelope.entities, staged);
    let staged_len = planner.staged.len();
    let applied = if args.dry_run {
        false
    } else {
        for chunk in planner.staged.chunks(MAX_BATCH_OPS) {
            args.batch.apply_batch(chunk)?;
        }
        if staged_len > clio_store::MAX_BATCH_OPS {
            planner.note(
                "batch committed in sequential transactions of up to 50 ops; \
                 only each chunk is atomic, earlier chunks persist on later failure"
                    .to_owned(),
            );
        }
        true
    };
    Ok(ImportReport {
        would_create: planner.create,
        would_skip: planner.skip,
        would_skip_duplicate: planner.skip_duplicate,
        would_reject: planner.reject,
        would_overwrite: planner.overwrite,
        would_skip_invalid: planner.skip_invalid,
        skipped_invalid: planner.skipped_invalid,
        created_ids: if applied {
            planner
                .staged
                .iter()
                .filter_map(clio_store::BatchWrite::created_item)
                .map(|item| item.id.clone())
                .collect()
        } else {
            Vec::new()
        },
        rejection_samples: planner.samples,
        dry_run: args.dry_run,
        applied,
        notes: planner.notes,
    })
}

/// The refusal every filesystem access, type, or UTF-8 failure reports, so a
/// caller cannot tell one of those failures from another.
fn source_unreadable() -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        "bundle source is not a readable bundle file",
    )
}

/// The refusal an over-cap source reports: no size, no cap, no host metadata.
fn source_oversize() -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        "bundle source exceeds the size limit",
    )
}

/// The refusal a source holding more JSON values than an HTTP body may hold
/// reports. It names no cap, as the size refusal does.
fn source_too_many_values() -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        "bundle source holds too many JSON values",
    )
}

/// The refusal a source whose text is not JSON reports, without the parse
/// detail or its offset.
fn source_not_json() -> AmError {
    AmError::new(ErrorCode::InvalidArgument, "bundle JSON invalid")
}

/// Read one bundle source, refusing a non-regular file and any size over
/// `max_bytes`.
///
/// Metadata is checked before the open because opening a FIFO with no writer
/// blocks forever. The reported size is refused right after the type check, so
/// the common oversize file costs no read and no buffer. Bytes are still read
/// through `take(max_bytes + 1)` because the reported size can be stale or
/// wrong: that bound is the real enforcement. Content over the cap is detected
/// without loading the whole file, and the UTF-8 decode runs only after the cap
/// passes. The open is re-checked because the path can be replaced between the
/// two calls.
fn read_bundle_source(path: &str, max_bytes: u64) -> Result<String, AmError> {
    let meta = std::fs::metadata(path).map_err(|_| source_unreadable())?;
    if !meta.is_file() {
        return Err(source_unreadable());
    }
    if meta.len() > max_bytes {
        return Err(source_oversize());
    }
    let file = std::fs::File::open(path).map_err(|_| source_unreadable())?;
    if !file.metadata().map_err(|_| source_unreadable())?.is_file() {
        return Err(source_unreadable());
    }
    let mut bytes = Vec::new();
    let mut bounded = file.take(max_bytes + 1);
    bounded
        .read_to_end(&mut bytes)
        .map_err(|_| source_unreadable())?;
    if bytes.len() as u64 > max_bytes {
        return Err(source_oversize());
    }
    String::from_utf8(bytes).map_err(|_| source_unreadable())
}

/// Verify the completeness manifest before any write.
///
/// Both canonical forms must match the manifest: the typed entity payload and
/// the raw `entities` JSON re-serialized. They are equal for legitimate
/// bundles (`canonical_entities_bytes` canonicalizes through a sorted `Value`)
/// and any payload tampering breaks at least the raw form.
fn verify_checksums(parsed: &ParsedBundle) -> Result<(), AmError> {
    let manifest = &parsed.envelope.manifest;
    if manifest.format_version != parsed.envelope.format_version {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "bundle manifest format_version {} does not match envelope {}",
                manifest.format_version, parsed.envelope.format_version
            ),
        ));
    }
    let typed = bundle::entities_checksum(&parsed.envelope.entities);
    let raw = bundle::sha256_hex_bytes(&bundle::canonical_value_bytes(&parsed.raw_entities));
    if typed != manifest.content_sha256 || raw != manifest.content_sha256 {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "bundle checksum mismatch: manifest {}, canonical {}, raw-file {}",
                manifest.content_sha256, typed, raw
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod import_tests;

#[cfg(test)]
#[path = "import_erase_tests.rs"]
mod import_erase_tests;

#[cfg(test)]
#[path = "import_atomicity_tests.rs"]
mod import_atomicity_tests;

#[cfg(test)]
#[path = "import_context_tests.rs"]
mod import_context_tests;

#[cfg(test)]
#[path = "import_context_persona_tests.rs"]
mod import_context_persona_tests;

#[cfg(test)]
#[path = "import_restore_tests.rs"]
mod import_restore_tests;

#[cfg(test)]
#[path = "import_rekey_tests.rs"]
mod import_rekey_tests;

#[cfg(test)]
#[path = "import_secret_scrub_tests.rs"]
mod import_secret_scrub_tests;

#[cfg(test)]
#[path = "import_gist_bound_tests.rs"]
mod import_gist_bound_tests;

#[cfg(test)]
#[path = "import_nothing_restored_tests.rs"]
mod import_nothing_restored_tests;

#[cfg(test)]
#[path = "import_round_trip_tests.rs"]
mod import_round_trip_tests;

#[cfg(test)]
#[path = "import_read_bound_tests.rs"]
mod import_read_bound_tests;

#[cfg(test)]
#[path = "import_value_bound_tests.rs"]
mod import_value_bound_tests;

#[cfg(test)]
#[path = "import_duplicate_skip_tests.rs"]
mod import_duplicate_skip_tests;
