// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for a bank that holds a subject in every table an
//! erasure reads, and for reading back all rows of one bank.
//!
//! ## Owns
//! - `fill`, which writes the subject's records, sync copies, conflicts, push
//!   watermarks, and persona context of one bank
//! - `name_shared_slot`, a key row of a bank that names the shared slot
//! - `EraseStore`, what an erasure scenario needs from a backend, with
//!   `bank_rows`, every row of a bank in every table with a bank column
//! - `Open`, how a scenario gets a store with no other rows in it
//!
//! ## Does not own
//! - The scenarios (`sqlite_erase_slot_tests`, `sqlite_erase_slot_copies_tests`)
//! - The write set of subject content (`subject_slot_fixtures`)
//!
//! ## Boundary
//!
//! A table that starts to hold subject content should normally add a row here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::copy_owner_fixtures::{dead_letter, journal, owned_by};
use crate::dek::DekProvider;
use crate::erase_test_support::persona_with_context;
use crate::migrate::IntoAmError;
use crate::persona_store::PersonaStore;
use crate::push_watermark::encode_watermark;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{LATER, SlotStore, all_writes, seed};
use crate::sync_store::SyncConflictRow;
use crate::sync_store_rows::WM_ENTITY_SEP;
use std::sync::Arc;

/// The label of the watermark `fill` stores.
pub(crate) const WATERMARK: &str = "push_wm:item";

/// Opens a store without any row, over the key store it is given.
pub(crate) type Open<'a, S> = &'a dyn Fn(Arc<dyn DekProvider>) -> S;

/// What an erasure scenario needs from a backend.
pub(crate) trait EraseStore: SlotStore + ComplianceStore + PersonaStore {
    /// Every row of `bank`, in every table with a bank column, sorted.
    fn bank_rows(&self, bank: &str) -> Vec<String>;
}

/// Write `subject` into every table of `bank` that can hold it.
pub(crate) fn fill(store: &impl EraseStore, bank: &str, subject: &str) {
    seed(store, bank, subject);
    for (name, outcome) in all_writes(store, bank, subject) {
        outcome.unwrap_or_else(|err| panic!("{name}: {err}"));
    }
    fill_copies(store, bank, subject);
    store
        .put_stable_entry(&persona_with_context(bank), "agent")
        .unwrap();
}

/// The sync copies alone: one the subject owns, one no one is known to own, and
/// what names an entity id beside them.
pub(crate) fn fill_copies(store: &impl EraseStore, bank: &str, subject: &str) {
    for (id, kind, owner) in [
        ("owned", "task", Some(owned_by(subject))),
        ("unknown", "triple", None),
    ] {
        store
            .journal_append(&journal(bank, id, kind, owner.clone()))
            .unwrap();
        store
            .dead_letter_open(&dead_letter(bank, id, kind, owner))
            .unwrap();
    }
    store
        .conflict_insert(&SyncConflictRow {
            bank_id: bank.into(),
            entity_kind: "item".into(),
            entity_id: format!("{bank}-item"),
            winner_mutation_id: "winner".into(),
            loser_mutation_id: "loser".into(),
            winner_transaction_time: LATER.into(),
            loser_transaction_time: LATER.into(),
            winner_device_id: "dev-1".into(),
            loser_device_id: "dev-2".into(),
            created_at: LATER.into(),
        })
        .unwrap();
    let token = encode_watermark(bank, &format!("{LATER}{WM_ENTITY_SEP}{bank}-item"));
    store.cursor_set(bank, WATERMARK, &token).unwrap();
}

/// Give `bank` a live key row that names the shared slot of `subject`.
pub(crate) fn name_shared_slot(store: &impl EraseStore, bank: &str, subject: &str) {
    store.sql(&format!(
        "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
         VALUES ('{bank}', '{subject}', '{subject}', 'unset', 't0')"
    ));
}

impl EraseStore for SqliteStore {
    fn bank_rows(&self, bank: &str) -> Vec<String> {
        let tables = self.strings(
            "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c
             WHERE m.type = 'table' AND c.name = $1",
            "bank_id",
        );
        let mut found = self
            .with_conn(|conn| {
                let mut found = Vec::new();
                for table in &tables {
                    let mut stmt = conn
                        .prepare(&format!("SELECT * FROM \"{table}\" WHERE bank_id = ?1"))
                        .am("test prepare")?;
                    let columns = stmt.column_count();
                    let mut rows = stmt.query([bank]).am("test query")?;
                    while let Some(row) = rows.next().am("test row")? {
                        let values: Vec<_> = (0..columns).map(|i| row.get_ref_unwrap(i)).collect();
                        found.push(format!("{table} {values:?}"));
                    }
                }
                Ok(found)
            })
            .unwrap();
        found.sort();
        found
    }
}
