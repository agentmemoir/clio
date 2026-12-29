// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is the `clio-compliance` crate root: the transparency, inspection,
//! correction, verified-erasure surface over existing write-path data
//! Plus the additive harness workspace tools
//! (harness workspace tools): ephemeral scratchpad, single-slot canonical slots,
//! reviewer validate, and read-only stats.
//!
//! ## Owns
//! - `audit_trail` reconstruction entrypoint with secret masking
//! - `correct` routing: discrete item corrections vs continuous attribute
//!   adjustments, with mandatory reason validation
//! - `erase_request` verified crypto-shredding workflow and its authorization gate
//! - `erase_confirmed_request` retry contract for a confirmed erasure, and
//!   `reconcile_erasure_actions` over the actions it left pending
//! - `scope_inventory` read-only local compliance scope ledger
//! - `Scratchpad` ephemeral session workspace with quotas and TTL
//! - `canonical_put` / `canonical_get` single-slot adapter
//! - `validate` reviewer actions (attest / update / invalidate / discard)
//! - `stats` read-only bank/tier/category reporter
//!
//! ## Does not own
//! - Backend SQL (`clio-store` owns both backends)
//! - MCP argument decoding and tool schema publication (`clio-mcp`)
//! - Operational noise cleanup (hygiene) and discard paths (other phases own those)
//!
//! ## Boundary
//!
//! Changes to the correction routing, audit masking, erasure workflow,
//! scratchpad quotas, canonical slots, reviewer routing, or stats shape should
//! normally require changes here. Changes to storage SQL or MCP bindings should
//! not require changes here.
//!
//! Keep this crate focused on the audit / correct / erase / workspace services.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::module_name_repetitions)]

mod action_event_log;
mod audit;
mod bank_value_denial;
mod bundle;
mod canonical;
mod copy_disposition;
mod correct;
mod denial_check;
mod erase;
mod erase_slots;
mod erasure_journal;
mod erasure_journal_file;
mod erasure_not_found;
mod erasure_reconcile;
mod erasure_retry;
mod erasure_step_probe;
mod export;
mod export_custody;
mod export_mask;
mod export_seal;
#[cfg(test)]
mod export_seal_test_support;
mod export_subject;
mod import;
mod inventory;
mod inventory_link_read;
mod journal_denial;
#[cfg(test)]
mod local_action_probe;
mod local_review;
mod local_review_export;
mod restore_guard;
mod salt;
#[cfg(test)]
mod salt_test_support;
mod scratchpad;
mod stats;
pub mod subject_bank_coordination;
mod subject_peer;
mod subject_request;
mod subject_request_events;
mod subject_request_frozen;
mod subject_request_manifest;
mod subject_request_reads;
mod subject_request_report;
mod subject_request_scope_gate;
pub mod subject_request_service;
pub mod subject_request_store_wiring;
mod subject_request_transition;
mod validate;

pub use action_event_log::{ActionEventLog, RecordOutcome};
pub use audit::{AuditTrailView, audit_trail};
pub use bank_value_denial::erased_bank_values_hash;
pub use bundle::{
    BUNDLE_FORMAT, BUNDLE_FORMAT_VERSION, BundleEnvelope, CompletenessManifest, ExportContentMode,
    ExportEntities, OpaqueItem, ParsedBundle, canonical_entities_bytes, canonical_value_bytes,
    entities_checksum, parse_bundle, sha256_hex_bytes, validate_envelope,
};
pub use canonical::{CanonicalValue, canonical_get, canonical_subject};
pub use copy_disposition::{
    CopyAction, CopyClosureFacts, CopyCustodyClass, CopyDisposition, CopyDispositionOutcome,
    CopyOwner, CopyRequiredAction, CopyState, copy_closure_facts, peer_copy_disposition,
};
pub use correct::{
    BeliefContextCorrectArgs, BeliefContextCorrector, CorrectArgs, CorrectOutcome, CorrectResult,
    correct, correct_belief_context,
};
pub use denial_check::deployment_denial_check;
pub use erase::{
    DEFAULT_REASON_CODE, EraseArgs, EraseEvent, EraseOutcome, EraseSink, EraseVecSink,
    erase_request,
};
pub use erasure_journal::{
    ArchiveClaim, AuthorityRefusal, DenialRecord, ErasureJournal, JournalState, MemberFacts,
    SCHEMA_VERSION, check_archive_authority, check_recorded_salt, handoff, initialize_new_empty,
    load_journal, record_denial,
};
pub use erasure_reconcile::{
    ErasureReconcileReport, ErasureResume, ErasureRetryEnv, reconcile_erasure_actions,
};
pub use erasure_retry::erase_confirmed_request;
pub use export::{ExportArgs, ExportDelivery, ExportFilter, ExportOutcome, export};
pub use export_custody::export_custody_files::unique_staging_dir;
pub use export_custody::{
    CustodyState, DeliveryRefusal, DeliveryResult, DeliverySpec, OpenDestination, deliver_export,
    reconcile_open_destinations,
};
pub use export_seal::MAGIC as READABLE_EXPORT_SEAL_MAGIC;
pub use import::{ImportArgs, ImportReport, SkippedInvalid, import};
pub use inventory::{
    Custody, InventoryBackend, InventoryFacts, InventoryInput, InventoryPaths, InventoryRow, Owner,
    Readability, RetentionAction, ScopeInventory, scope_inventory,
};
pub use journal_denial::JournalDenialProbe;
pub use local_review::{
    DEFAULT_REVIEW_LIMIT, LocalReviewPage, LocalReviewQuery, MAX_REVIEW_LIMIT, ReviewOutputRoute,
    record_review_output_custody, review_local_events, review_output_routes,
};
pub use local_review_export::write_review_export;
pub use restore_guard::{
    CopyCustodyFacts, JournalHold, RESTORE_EVENT_KIND, RESTORE_EVENT_SCOPE, RestoreGuard,
    RestoreGuardRefusal, RestoreRequest, begin_restore, check_copy_custody, check_restore_at_plan,
    copy_digest_of, custody_refusal_parts, reconcile_restore_actions,
};
pub use salt::{
    existing_tombstone_salt_at, tombstone_salt_at, tombstone_salt_fingerprint_at,
    tombstone_salt_fingerprint_of,
};
pub use scratchpad::{MAX_KEYS, MAX_TOTAL_BYTES, Scratchpad, TTL};
pub use stats::{PressureCounts, StatsInputs, StatsReport, stats};
pub use subject_peer::{
    begin_denial, derived_peer_states, mark_acknowledged, mark_delivered, mark_refused,
    peer_action_id, record_disposition, snapshot_peers,
};
pub use subject_request::{
    FinalOutcome, PathOwner, PathSlot, PathState, PeerEnablement, PeerState, RegisterOutcome,
    RequestAction, RequestActionKind, RequestActionState, RequestCommand, RequestKind,
    RequestScope, RequestState, StateCategory, SubjectRequestLedger, SubjectRequestRecord,
    VerificationResult, transition,
};
pub use subject_request_events::{
    ACTION_EVENT_TYPE, ACTION_EVENT_VERSION, ActionEventKind, ActionIntent, ActionOutcome,
    ActionPayload, BindingControls, BindingRefusal, ClosureBlock, ClosureInputs, PendingResult,
    ProtectedAction, RestoreInputs, RestoreRefusal, SubjectActionEvent, accept_closure,
    check_binding, check_restore, peer_denial_event, record_peer_denial_intent,
    record_peer_denial_outcome,
};
pub use subject_request_manifest::{
    CopyCustodyManifest, DIGEST_ALGORITHM_PREFIX, KEY_COPY_DIGEST, KEY_PRODUCED_AT, KEY_PRODUCER,
    KEY_RECEIVED_AT, KEY_RECEIVER,
};
pub use subject_request_reads::{
    ErasureSummary, RequestCopy, RequestDetail, RequestSummary, list_erasures, list_requests,
    list_subject_banks, list_subjects, report,
};
pub use subject_request_service::{
    PendingOperatorAction, RequestOutcome, RequestStatusReport, SubjectRequestEnv,
    TechnicalCompletion, apply_command, close, derive_peer_enablement, open, peer_disposition,
    peer_report, record_copy, record_exception, retry_erasure, review_events,
};
pub use validate::{ValidateAction, ValidateArgs, ValidateOutcome, validate};

#[cfg(test)]
// Re-exported so the sibling suites keep their crate-root import paths;
// the suites themselves are declared by their owning production files.
pub(crate) use export_subject::export_subject_scenarios_tests;
#[cfg(test)]
mod export_dest_fixtures;
#[cfg(test)]
mod export_history_fixtures;
#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod import_apply_seam;
#[cfg(test)]
mod import_fixture;
#[cfg(test)]
mod import_fixture_signals;
#[cfg(test)]
mod inventory_direct_fixtures;
#[cfg(test)]
// Renamed from `inventory_fixture.rs` so the gate-boundary naming exemption
// (`*_fixtures.rs`) applies; the module keeps its old name because the test
// modules import through `crate::inventory_fixture`.
#[path = "inventory_fixtures.rs"]
mod inventory_fixture;
#[cfg(test)]
mod inventory_map_fixtures;
#[cfg(test)]
mod inventory_pg_credentials_tests;
#[cfg(test)]
mod inventory_pg_support_tests;
#[cfg(test)]
#[path = "inventory_pg_tests.rs"]
mod inventory_pg_tests;
#[cfg(test)]
pub(crate) use local_review_export::review_export_scenarios_tests;
#[cfg(test)]
mod subject_request_events_tests;
#[cfg(test)]
mod subject_request_service_fixtures;
#[cfg(test)]
mod test_unique;
