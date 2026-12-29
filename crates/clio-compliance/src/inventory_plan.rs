// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the fixed row table of the compliance scope
//! ledger: one planned row per family and auxiliary record the ledger always
//! reports.
//!
//! ## Owns
//! - The fixed `ROW_PLAN` table and its report order
//!
//! ## Does not own
//! - The `RowPlan` schema and plan-to-store matching (`inventory_rows`)
//! - Deciding whether a row is open (`scope_inventory` in the parent module)
//!
//! ## Boundary
//!
//! Changes to which families the ledger reports, or to what is known about a
//! family, should normally require changes here. Changes to the row schema or
//! to how the plan is matched against a live store should not.
//!
//! Keep this module focused on the fixed row table.

use super::RowPlan;
use crate::inventory::{Custody, Owner, Readability, RetentionAction, RowSource};

/// A subject's key: the shared slot of the subject, or the slot a bank has for it.
const SUBJECT_DEK: &str = "subject DEK (subject_keys.dek_ref or subject_bank_keys.dek_ref)";

#[path = "inventory_plan_bank.rs"]
mod inventory_plan_bank;
#[path = "inventory_plan_slots.rs"]
mod inventory_plan_slots;

use self::inventory_plan_bank::{BANK_STRUCTURES, CONTINUOUS_ATTRIBUTES};
use self::inventory_plan_slots::{
    ARCHIVE_EXPERIMENTS, COPY_INVENTORY, DURABLE_REQUESTS, ERASURE_ADAPTERS, LOCAL_ERASURE_JOURNAL,
    LOCAL_EVENTS, PEER_ACTIONS, RESTORE_GUARDS, SUBJECT_FAMILY_LINKS,
};

/// Every row the ledger reports, in report order: the nine export families
/// (named exactly as the completeness manifest names them), then the derived
/// and bank structures, telemetry, sync state, key and tombstone records, the
/// legacy tables no code path uses, the local compliance slot tables, the file
/// and peer facts, and the source records the store does not hold. A `gap` is present exactly when the row has no
/// direct, resolvable subject link.
pub(crate) static ROW_PLAN: &[RowPlan] = &[
    RowPlan {
        family: "items",
        tables: &["items"],
        source: RowSource::Tables,
        link: Some("items.subject_id"),
        gap: Some("items.subject_id is nullable: a row without a link has no subject"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(SUBJECT_DEK),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "triples",
        tables: &["triples"],
        source: RowSource::Tables,
        link: Some("triples.item_id -> items.subject_id"),
        gap: Some("no data-subject column: the SPO subject is not a data-subject id"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(
            "carrier item's subject DEK (subject_keys.dek_ref or subject_bank_keys.dek_ref)",
        ),
        action: RetentionAction::Erase,
        proof: "crates/clio-types/src/triple.rs",
    },
    RowPlan {
        family: "assoc_edges",
        tables: &["assoc_edges"],
        source: RowSource::Tables,
        link: None,
        gap: Some("no subject column: bank-scoped graph edges between item ids"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: None,
        action: RetentionAction::Prune,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "persona_stable",
        tables: &["persona_stable_entries"],
        source: RowSource::Tables,
        link: None,
        gap: Some("no subject column: the persona document is bank-scoped"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some("bank DEK"),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "persona_preferences",
        tables: &["persona_preferences"],
        source: RowSource::Tables,
        link: None,
        gap: Some("no subject column: preferences are bank-scoped, not per subject"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: Some("context_cipher: bank DEK"),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "tasks",
        tables: &["task_records"],
        source: RowSource::Tables,
        link: Some("task_records.subject_id"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(SUBJECT_DEK),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "failures",
        tables: &["failure_records"],
        source: RowSource::Tables,
        link: Some("failure_records.subject_id"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(SUBJECT_DEK),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "beliefs",
        tables: &["beliefs", "belief_confidence_entries"],
        source: RowSource::Tables,
        link: Some("beliefs.subject_id (belief_confidence_entries via belief_id)"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(SUBJECT_DEK),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "tombstones",
        tables: &["compliance_tombstones"],
        source: RowSource::Tables,
        link: None,
        gap: Some("compliance_tombstones store a one-way subject_hash only"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Hashed,
        key_path: None,
        action: RetentionAction::Retain,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "derived_item_structures",
        tables: &[
            "index_pending",
            "item_embeddings*",
            "items_fts*",
            "memtree_nodes",
            "distilled_units",
            "distill_intents",
        ],
        source: RowSource::Tables,
        link: Some("item_id -> items.subject_id (derived rows only)"),
        gap: Some(
            "no subject column: a derived row is reachable via its item id; \
             index objects are represented by their shadow and index tables, \
             which the store measurement enumerates only as tables",
        ),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Metadata,
        key_path: Some("memtree_nodes.summary_gist: bank DEK"),
        action: RetentionAction::Regenerate,
        proof: "sql/002_vectors_sqlite.sql",
    },
    BANK_STRUCTURES,
    CONTINUOUS_ATTRIBUTES,
    RowPlan {
        family: "events",
        tables: &["audit_events", "hygiene_audit_logs"],
        source: RowSource::Tables,
        link: Some("audit_events.item_id, hygiene_audit_logs.item_id -> items.subject_id"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: None,
        action: RetentionAction::Retain,
        proof: "sql/002_vectors_sqlite.sql",
    },
    RowPlan {
        family: "sync_state",
        tables: &[
            "sync_cursors",
            "sync_mutations",
            "sync_conflicts",
            "sync_dead_letter",
            "sync_send_queue",
            "sync_closes",
        ],
        source: RowSource::Tables,
        link: None,
        gap: Some("no subject column: sync rows key on (bank_id, entity_id)"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(
            "server-sealed journal and dead-letter payload: subject DEK (subject_keys.dek_ref or subject_bank_keys.dek_ref), or bank DEK when it names no subject; client-sealed journal and dead-letter payload: peer sync key",
        ),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "subject_keys",
        tables: &["subject_keys"],
        source: RowSource::Tables,
        link: Some("subject_keys.subject_id"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::KeyMaterial,
        key_path: Some("subject_keys.dek_ref"),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "subject_bank_keys",
        tables: &["subject_bank_keys"],
        source: RowSource::Tables,
        link: Some("subject_bank_keys.subject_id (bank link: subject_bank_keys.bank_id)"),
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::KeyMaterial,
        key_path: Some("subject_bank_keys.dek_ref"),
        action: RetentionAction::Erase,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "persona_erase_tombstones",
        tables: &["persona_erase_tombstones"],
        source: RowSource::Tables,
        link: None,
        gap: Some("one purge per bank and no subject: the purge is bank-scoped"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Metadata,
        key_path: None,
        action: RetentionAction::Retain,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "legacy_tasks",
        tables: &["tasks"],
        source: RowSource::Tables,
        link: None,
        gap: Some("plaintext legacy table: no code path reads or writes its rows"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: None,
        action: RetentionAction::Prune,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "legacy_failures",
        tables: &["failures"],
        source: RowSource::Tables,
        link: None,
        gap: Some("plaintext legacy table: no code path reads or writes its rows"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: None,
        action: RetentionAction::Prune,
        proof: "sql/001_core.sql",
    },
    RowPlan {
        family: "legacy_tombstones",
        tables: &["tombstones"],
        source: RowSource::Tables,
        link: None,
        gap: Some("plaintext legacy table: the erase path writes compliance_tombstones"),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Plaintext,
        key_path: None,
        action: RetentionAction::Prune,
        proof: "sql/001_core.sql",
    },
    ARCHIVE_EXPERIMENTS,
    COPY_INVENTORY,
    DURABLE_REQUESTS,
    ERASURE_ADAPTERS,
    LOCAL_ERASURE_JOURNAL,
    LOCAL_EVENTS,
    PEER_ACTIONS,
    RESTORE_GUARDS,
    SUBJECT_FAMILY_LINKS,
    RowPlan {
        family: "store_file",
        tables: &[],
        source: RowSource::StoreFile,
        link: None,
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Sealed,
        key_path: Some(
            "subject DEKs and bank DEKs held in the per-store key file; client-sealed journal and dead-letter payload: peer sync key",
        ),
        action: RetentionAction::Retain,
        proof: "crates/clio-store/src/restore_state.rs",
    },
    RowPlan {
        family: "kms_file",
        tables: &[],
        source: RowSource::KmsFile,
        link: None,
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::KeyMaterial,
        key_path: Some("the file itself (DEK material at rest)"),
        action: RetentionAction::Retain,
        proof: "crates/clio-config/src/kms_path.rs",
    },
    RowPlan {
        family: "backup_archives",
        tables: &[],
        source: RowSource::BackupDir,
        link: None,
        gap: None,
        owner: Owner::Clio,
        custody: Custody::Operator,
        readability: Readability::Sealed,
        key_path: Some("the key file an archive carries beside the store payload"),
        action: RetentionAction::Retain,
        proof: "crates/clio-config/src/backup_path.rs",
    },
    RowPlan {
        family: "export_copies",
        tables: &[],
        source: RowSource::Copies,
        link: None,
        gap: Some("no caller copy declared: copies outside the store are untraced"),
        owner: Owner::Operator,
        custody: Custody::Caller,
        readability: Readability::Unknown,
        key_path: None,
        action: RetentionAction::Record,
        proof: "inventory_tests::a_declared_caller_copy_keeps_custody_and_is_never_deleted",
    },
    RowPlan {
        family: "stderr_events",
        tables: &[],
        source: RowSource::Fixed("process stderr (not stored)"),
        link: None,
        gap: Some("no durable stderr event store exists: stderr is not traced"),
        owner: Owner::Unknown,
        custody: Custody::Unknown,
        readability: Readability::Unknown,
        key_path: None,
        action: RetentionAction::Open,
        proof: "inventory_tests::scope_ledger_names_every_family_with_a_source_and_a_link_or_a_gap",
    },
    RowPlan {
        family: "enabled_peers",
        tables: &[],
        source: RowSource::Peers,
        link: None,
        gap: Some("no acknowledgement record exists to verify a peer's receipt"),
        owner: Owner::Peer,
        custody: Custody::Peer,
        readability: Readability::Metadata,
        key_path: None,
        action: RetentionAction::Open,
        proof: "inventory_tests::scope_ledger_names_every_family_with_a_source_and_a_link_or_a_gap",
    },
    RowPlan {
        family: "restore_routes",
        tables: &[],
        source: RowSource::Fixed("restore routes (not stored)"),
        link: None,
        gap: Some(
            "restore routes are code paths, not stored objects: the read-only \
             store measurement cannot reach them",
        ),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Unknown,
        key_path: None,
        action: RetentionAction::Open,
        proof: "crates/clio-store/src/restore_swap.rs",
    },
    RowPlan {
        family: "erasure_journal",
        tables: &[],
        source: RowSource::Fixed("erasure journal file (owner-only, outside the store)"),
        link: None,
        gap: Some(
            "the durable erasure journal is an owner-only file outside the store: the read-only store measurement cannot reach it",
        ),
        owner: Owner::Clio,
        custody: Custody::Clio,
        readability: Readability::Unknown,
        key_path: None,
        action: RetentionAction::Open,
        proof: "inventory_tests::scope_ledger_names_every_family_with_a_source_and_a_link_or_a_gap",
    },
];

#[cfg(test)]
#[path = "inventory_plan_tests.rs"]
mod plan_tests;
