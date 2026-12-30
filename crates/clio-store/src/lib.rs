// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is the `clio-store` crate root for dual-backend persistence:
//! Postgres+pgvector and SQLite with the vector backend behind the declared
//! `vector_backend` seam. `subject_id` means the
//! GDPR/data-subject key for DEKs — not an SPO triple subject.
//!
//! ## Owns
//! - The module graph and the public re-exports of the store API
//! - The crate-wide lint attributes
//!
//! ## Does not own
//! - Any store behaviour, which lives in the module that implements it
//! - The shared types, which live in `clio-types`
//!
//! ## Boundary
//!
//! Changes to which modules or names are public should normally require
//! changes here. Changes inside a module should not require changes here.
//!
//! Keep this module focused on wiring and re-exporting.

#![deny(missing_docs)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::type_complexity)]
#![allow(clippy::redundant_closure_for_method_calls)]
#![allow(clippy::match_same_arms)]
#![allow(clippy::doc_markdown)]
#![allow(clippy::unnecessary_lazy_evaluations)]
#![allow(clippy::redundant_clone)]
#![allow(clippy::option_if_let_else)]
#![allow(clippy::manual_map)]
#![allow(clippy::map_unwrap_or)]

mod assoc;
mod async_store;
mod attribute_map;
mod audit_model;
mod bank_key_rekey;
mod bank_registration;
mod bank_slot;
mod bank_value_rows;
pub use bank_value_rows::{BANK_VALUE_COLUMNS, holds_bank_value};
mod batch_model;
mod batch_postgres;
mod batch_sqlite;
#[cfg(test)]
mod batch_test_support_tests;
#[cfg(test)]
#[path = "batch_tests_persona.rs"]
mod batch_tests_persona;
mod belief_key;
mod belief_store;
mod belief_subject;
mod belief_subject_erased;
mod belief_subject_sweep;
mod belief_tx;
mod bootstrap;
mod compliance_store;
mod content_envelope;
mod content_read_errors;
mod continuous;
mod copy_inventory;
mod copy_inventory_converge;
mod copy_owner;
pub use copy_owner::{CopyOwner, CopyOwnerStore, CopySet, CopyTable, OwnedCopy};
mod db_url;
mod dead_letter_key;
mod dek;
mod dek_envelope;
mod dek_row;
mod dek_slots;
mod derived_tables;
mod destination_custody;
mod destination_custody_converge;
mod distill_intent;
mod distilled_evidence;
mod distilled_freshness;
mod distilled_referrer_rows;
mod distilled_referrers;
mod distilled_revision;
mod distilled_source_guard;
mod distilled_unit;
mod distilled_unit_codec;
mod distilled_unit_store;
mod durable_requests;
mod durable_requests_converge;
mod embedding_space;
mod erase_hash;
mod erase_key;
mod erase_ledger;
mod erase_notes;
mod erase_sync_copies;
pub use erase_sync_copies::{
    ERASED_SYNC_PAYLOAD, OWNERLESS_KINDS, dead_letter_subjects, named_items, owner_unknown,
};
mod erased_item_note;
mod erased_row_guard;
mod erased_subject_rows;
mod erasure_denial;
mod erasure_plan;
mod feed_page;
mod first_write;
mod history_store;
mod hygiene_seq;
mod hygiene_store;
mod index_store;
mod inspect_query;
mod item_persist;
mod item_update;
mod keyed_digest;
mod kms_migrate;
mod lexical_digest;
mod lexical_porter;
mod local_events;
mod local_events_converge;
mod local_kms_db;
mod local_kms_migrate;
mod local_kms_schema;
mod memtree_bank;
mod memtree_erasures;
mod memtree_model;
mod memtree_schema;
mod memtree_seal;
mod migrate;
mod model;
mod opaque_item_persist;
mod open_handles;
mod ops_store;
mod pair_slot_store;
mod peer_actions;
mod persona_store;
mod postgres;
mod postgres_assoc;
mod postgres_attribute;
mod postgres_audit;
mod postgres_backup_model;
mod postgres_belief;
mod postgres_bootstrap;
mod postgres_bootstrap_objects;
mod postgres_copy_owner;
mod postgres_correct;
mod postgres_coverage;
mod postgres_discard;
mod postgres_discovery;
mod postgres_distill_intent;
mod postgres_distilled_cascade;
mod postgres_distilled_claim;
mod postgres_distilled_unit;
mod postgres_distilled_unit_store;
mod postgres_dump;
mod postgres_envelope;
mod postgres_erase;
mod postgres_erase_read;
mod postgres_ext;
mod postgres_history_list;
mod postgres_history_read;
mod postgres_history_write;
mod postgres_hygiene;
mod postgres_index;
mod postgres_inspect;
mod postgres_live_slots;
mod postgres_memory;
mod postgres_memtree;
mod postgres_ops;
mod postgres_persona;
mod postgres_required;
mod postgres_restore;
mod postgres_restore_state;
mod postgres_store;
mod postgres_subject_slot;
mod postgres_sync;
mod postgres_sync_records;
mod postgres_sync_rows;
mod postgres_triple;
mod postgres_triple_asserted;
mod postgres_triple_read;
mod postgres_window;
mod purged_item_pass;
mod push_watermark;
pub use push_watermark::{PUSH_WATERMARK_LABEL, decode_watermark, encode_watermark};
mod refused_push;
pub use refused_push::{REFUSED_PUSH_MAX_BYTES, REFUSED_PUSH_MAX_ROWS, REFUSED_SYNC_PAYLOAD};
mod restore_key_count;
mod restore_key_destroyed;
mod restore_key_swap;
mod restore_payload_place;
mod restore_space;
mod restore_state;
mod restore_swap;
mod schema_converge;
mod schema_reshape;
mod sealed_copies;
mod send_queue;
mod send_queue_postgres;
mod send_queue_sqlite;
mod slot_move;
pub use slot_move::subject_sealed_columns;
mod snapshot_keys;
mod snapshot_slots;
mod space_reconcile;
mod sqlite;
mod sqlite_assoc;
mod sqlite_attribute;
#[path = "sqlite_attribute_context.rs"]
mod sqlite_attribute_context;
mod sqlite_audit;
mod sqlite_belief;
mod sqlite_content;
mod sqlite_copy_owner;
mod sqlite_correct;
mod sqlite_coverage;
mod sqlite_discard;
mod sqlite_distill_intent;
mod sqlite_distilled_claim;
mod sqlite_distilled_unit;
mod sqlite_distilled_unit_store;
mod sqlite_envelope;
mod sqlite_erase;
mod sqlite_erase_fan_out;
mod sqlite_erase_notes;
mod sqlite_erase_purge;
mod sqlite_erase_records;
mod sqlite_erase_slot;
mod sqlite_erase_triples;
mod sqlite_history_list;
mod sqlite_history_read;
mod sqlite_history_triple;
mod sqlite_history_write;
mod sqlite_hygiene;
mod sqlite_index;
mod sqlite_index_queue;
mod sqlite_inspect;
mod sqlite_integrity;
mod sqlite_knn;
mod sqlite_memory;
mod sqlite_memtree;
mod sqlite_ops;
mod sqlite_path;
mod sqlite_persona;
mod sqlite_snapshot;
mod sqlite_store;
mod sqlite_sync;
mod sqlite_sync_rows;
mod sqlite_triple;
mod sqlite_triple_asserted;
mod sqlite_triple_invalidate;
mod sqlite_triple_read;
mod sqlite_vfs;
mod sqlite_window;
mod store;
mod store_gate;
mod store_lock;
mod store_lock_pids;
mod subject_items;
pub use subject_items::{SubjectItemCount, SubjectItemStore};
mod subject_slot;
mod sync_records;
mod sync_store;
#[path = "sync_store_rows.rs"]
mod sync_store_rows;
mod triple_assertion;
mod triple_cipher;
mod triple_invariant;
mod triple_map;
mod triple_reshape;
mod vector_backend;
mod vector_ddl;
mod window_query;

pub use assoc::{
    AssocPolicy, canonical_pair, coactivation_id, effective_weight, explicit_id, grow,
    parse_millis, should_prune,
};
pub use async_store::{AsyncStore, BlockingAsyncStore};
pub use audit_model::{
    AuditTrailEntry, BeliefConfidencePoint, CorrectionOutcome, CorrectionSpec, ItemAuditTrail,
    ItemRevision,
};
pub use bank_slot::{bank_slot, subject_bank_slot};
pub use batch_model::{BatchStore, BatchWrite, MAX_BATCH_OPS};
pub use belief_store::{BeliefStore, ContextMerge, context_corrected_at};
pub use belief_subject::keyed_generated_subject;
pub use bootstrap::{StoreBackend, StoreOpenOptions, open_store};
pub use compliance_store::{
    BankScopeStore, ComplianceStore, ComplianceTombstoneView, SubjectBankSlot, SubjectEraseOutcome,
    SubjectEraseSpec,
};
pub use content_read_errors::{is_erased_content, is_purged_content, is_unreadable_content};
pub use continuous::ContinuousStore;
pub use copy_inventory::{CopyInventoryRow, CopyInventoryStore};
pub use dek::{CiphertextEnvelope, DekProvider, LocalDevKms, composite_row_id};
pub use derived_tables::{TableDataClass, table_data_class};
pub use destination_custody::{DestinationCustodyRow, DestinationCustodyStore};
pub use distill_intent::DistillIntent;
pub use distilled_evidence::{EvidenceEntry, RevisionEvidence, evidence_from_items};
pub use distilled_freshness::{
    ClaimedSourceState, UnitFreshness, compute_freshness, unit_freshness,
};
pub use distilled_revision::{projected_unit_id, revision_item_id, snapshot_projection};
pub use distilled_unit::{
    DISTILLED_UNIT_RECORD_VERSION, DistilledUnitRecord, HUB_DISTILL_EDGE_RELATIONSHIP,
    STALE_REVISION_REJECTED, STALE_SOURCE_CHANGED, STALE_SOURCE_REMOVED, SourceUse, unit_withheld,
};
pub use distilled_unit_store::DistilledUnitStore;
pub use durable_requests::{DurableRequestRow, DurableRequestStore};
pub use embedding_space::{
    ANN_HALFVEC_MAX_DIMS, ANN_VECTOR_MAX_DIMS, DEFAULT_EMBEDDING_MODEL, EmbeddingSpace, IndexMode,
    MAX_VECTOR_DIMS, SETTING_EMBEDDING_DIM, SETTING_EMBEDDING_MODEL,
};
pub use erase_hash::sha256_hex;
pub use erasure_denial::{DenialCheck, DenialVerdict, ErasureDenial};
pub use erasure_plan::{DeniedSlot, ErasurePlan, FoundContent, VALUES_KEPT};
pub use history_store::{HistoryStore, ItemEnd, ItemVersion};
pub use hygiene_store::{HygieneLogEntry, HygieneStore};
pub use index_store::{IndexStore, matched_words};
pub use journal_seal::{generated_text_subject, journal_seal_slot, journal_subject};
pub use keyed_digest::{keyed_digest, keyed_digest_hex};
pub use local_events::{LocalEventIntent, LocalEventState, LocalEventStore, LocalEventView};
pub use memtree_erasures::{ItemTaskStore, MemTreeErasureStore, MemTreeErasures};
pub use memtree_model::{MemTreeNodeRecord, MemTreeQuery};
pub use migrate::{
    SCHEMA_VERSION, canonical_optional_stamp, canonical_stamp, canonical_ts, canonical_write_stamp,
    is_epoch_stamp, millis_to_rfc3339, now_iso8601, sqlite_vec_missing,
};
pub use model::{
    AssocEdgeRecord, AssocKind, EMBEDDING_DIMS, EmbeddingDims, IndexCoverage, IndexJob,
    InspectSource, InspectValidity, ItemIdentity, ItemInspectFilter, ItemInspectRow, KnnHit,
    OpaqueItemRecord, SearchHit, VectorSlot,
};
pub use ops_store::{IntegritySignals, OpsStore, StoreCounts};
pub use pair_slot_store::PairSlotStore;
pub use peer_actions::{
    PeerActionBinding, PeerActionDisposition, PeerActionKind, PeerActionRow, PeerActionState,
    PeerActionStore, PeerActionTarget,
};
pub use persona_store::PersonaStore;
pub use pg_probe::DatabaseReport;
pub use pg_tls::{
    Connection, SslChoice, connect as connect_postgres, is_loopback, parse_connection,
};
pub use postgres::PostgresStore;
pub use postgres_backup_model::{PgColumn, PgTable, compare_table_sets, member_name, quote_ident};
pub use postgres_dump::{
    PG_CONSISTENCY, PG_METHOD, PostgresDumpFacts, TableDump, snapshot_postgres_into,
};
pub use postgres_restore::{
    PostgresRestoreReport, PostgresRestoreRequest, RestoreTable, restore_postgres,
};
pub use postgres_restore_state::{PostgresTargetState, postgres_target_state};
pub use restore_key_count::live_keys_not_in;
pub use restore_key_swap::{KeyStoreHold, KeySwapReport};
pub use restore_space::{DiskSpace, SpaceCheck, SpaceFootprint, preflight_restore};
pub use restore_state::{SqliteFileState, sqlite_file_state, sqlite_file_state_unheld};
pub use restore_swap::{
    KeyPlacement, SwapReport, SwapRequest, refuse_not_a_key_store, swap_sqlite_store,
};
pub use send_queue::{PushSettlement, QueuedSend, SendQueueStore, one_record_body};
pub use snapshot_keys::{KeyMemberSource, key_member_source, snapshot_key_store_into};
pub use snapshot_slots::RecordedSlots;
pub use space_reconcile::{SpaceReconcile, configured_embedding_space, space_switch_confirmed};
pub use sqlite::{STORE_BUSY_TIMEOUT, SqliteStore};
pub use sqlite_content::sqlite_content_digest;
pub use sqlite_integrity::sqlite_integrity_ok;
pub use sqlite_ops::sqlite_store_counts;
pub use sqlite_snapshot::{
    CONSISTENCY, METHOD, PAYLOAD_MEMBER, SnapshotFacts, StoreHold, snapshot_sqlite_into,
};
pub use store::Store;
pub use store_lock::ExclusiveHold;
pub use sync_store::{
    DeadLetterPageStore, DeadLetterStatus, FeedRecord, JournalAppendOutcome, OpenDeadLetter,
    SyncConflictRow, SyncDeadLetterRow, SyncFeedRow, SyncJournalRow, SyncStore,
};
pub use triple_assertion::TripleAssertion;
pub use vector_backend::{ensure_registered as register_vector_backend, sqlite_vector_ddl};
pub use vector_ddl::{HALFVEC_MIN_VERSION, pgvector_supports_halfvec, postgres_vector_ddl};

pub use clio_types::{
    AttributeSchema, ContinuousPoint, ContinuousState, SearchDomain, TimeAxis, TripleAddOutcome,
    TripleEndOutcome, TripleQuery, TripleRecord, UpdateRule, ensure_discrete_update_rule,
    interval_contains,
};
pub use zeroize::Zeroizing;

#[cfg(test)]
mod bank_values_fixtures;
#[cfg(test)]
mod conflict_id_fixtures;
#[cfg(test)]
mod content_writers_tests;
#[cfg(test)]
mod copy_owner_fixtures;
#[cfg(test)]
mod erase_notes_fixtures;
#[cfg(test)]
mod erase_test_support;
#[cfg(test)]
mod erased_subject_message_tests;
#[cfg(test)]
mod index_queue_tests;
mod journal_seal;
mod late_conflict;
mod late_copy;
#[cfg(test)]
mod pg_fixtures;

mod pg_advisory_keys;
mod pg_lock;
mod pg_probe;
mod pg_scoped_schema;
#[cfg(any(test, feature = "test-support"))]
pub mod pg_skip;
#[cfg(any(test, feature = "test-support"))]
pub mod pg_test_target;
mod pg_tls;
mod pg_tls_warning;
mod pg_url;
#[cfg(any(test, feature = "test-support"))]
pub mod shared_slot_test_support;
mod tls_trust;

#[cfg(test)]
mod test_unique;
#[cfg(test)]
mod unclear_owner_fixtures;

/// The shared test database's URL in the test schema, for the tests of the other
/// crates that open the database itself rather than a [`ScopedSchema`].
#[cfg(any(test, feature = "test-support"))]
pub use db_url::postgres_url_from_env;
/// Serialize tests that share `CLIO_DATABASE_URL` / Compose Postgres across
/// crates: every shared-Postgres test takes this guard first. A helper that
/// opens the shared database must *return* this guard to its caller rather than
/// take it locally, or the lock is released the moment the helper returns and
/// the caller's queries run unguarded.
pub use pg_lock::{PgTestGuard, lock_pg_test, pg_test_lock_held};
pub use pg_probe::probe as probe_postgres;
/// Give one test a private Postgres schema: the harness for assertions over a
/// store-global view (a drain report, coverage counts) on the shared database.
pub use pg_scoped_schema::ScopedSchema;
/// The text of a write that the store refuses because a newer release gated it.
pub use store_gate::REFUSAL as STORE_GATE_REFUSAL;
/// Let a test write to a store over a `SQLite` connection of its own.
#[cfg(any(test, feature = "test-support"))]
pub use store_gate::mark_sqlite;
