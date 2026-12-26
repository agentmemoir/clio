// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite compliance-erasure transactions:
//! the derived-row purge and shred marker that commit first, the DEK
//! destruction that follows them, and the content-free tombstone insert.
//!
//! ## Owns
//! - `ComplianceStore` implementation for [`SqliteStore`]
//! - The SQLite erasure split: the purge and shred marker commit, then the DEK
//!   destruction, then the tombstones and audit row
//! - The bank-level persona erase tombstone written for every bank whose
//!   persona context this erasure purges (fail-closes later persona writes)
//! - Cross-bank fan-out of the derived-structure purge, which commits before
//!   the DEK is destroyed
//!
//! ## Does not own
//! - The key slot of an erasure and the banks it covers (`sqlite_erase_slot`)
//! - Erasure authorization/confirmation or telemetry (`clio-compliance`)
//! - Postgres parity (see `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to transaction ordering, tombstones, or the KMS probe should normally
//! require changes here. Changes to the purge SQL should require
//! `sqlite_erase_purge`; changes to the contract should require `compliance_store`.
//!
//! Keep this module focused on the SQLite erasure transaction.

use crate::compliance_store::{
    ComplianceStore, ComplianceTombstoneView, SubjectEraseOutcome, SubjectEraseSpec, validate_spec,
};
use crate::erase_hash::sha256_hex;
use crate::erase_ledger::{audit_id, old_audit_id, tombstone_id};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use rusqlite::params;

impl SqliteStore {
    /// Run one erasure step with the connection's `secure_delete` enabled.
    pub(crate) fn with_secure_delete<T>(
        &self,
        body: impl FnOnce(&mut Connection) -> Result<T, AmError>,
    ) -> Result<T, AmError> {
        self.with_conn(|conn| {
            // Destroying the DEK makes every sealed body unreadable, but a
            // DELETE only unlinks a row: SQLite leaves the freed pages' bytes in
            // the file, where a copy of the database, a backup, or a volume
            // snapshot would still read them. `secure_delete` overwrites what it
            // frees, so the attestation is true at the byte level and not just
            // at the row level. It is scoped to this call, which spans both
            // erasure transactions (the store's connection lock is held for the
            // whole call), and restored on the way out, so ordinary writes pay
            // nothing for it.
            let prior_secure_delete = read_secure_delete(conn)?;
            conn.execute_batch("PRAGMA secure_delete = ON")
                .am("erase enable secure_delete")?;
            let done = body(conn);
            let restored = write_secure_delete(conn, prior_secure_delete);
            match (done, restored) {
                (Ok(outcome), Ok(())) => Ok(outcome),
                (Err(e), _) => Err(e),
                (Ok(_), Err(e)) => Err(e),
            }
        })
    }

    fn tombstones_where(
        &self,
        where_sql: &str,
        values: impl rusqlite::Params,
    ) -> Result<Vec<ComplianceTombstoneView>, AmError> {
        self.with_conn(|conn| {
            let sql = format!(
                "SELECT request_id, legal_basis, subject_hash, item_id_hash, category,
                        reason_code, deleted_at
                 FROM compliance_tombstones
                 WHERE {where_sql}
                 ORDER BY item_id_hash NULLS LAST, request_id, deleted_at"
            );
            let mut stmt = conn.prepare(&sql).am("tombstones prepare")?;
            let rows = stmt
                .query_map(values, |r| {
                    Ok(ComplianceTombstoneView {
                        request_id: r.get(0)?,
                        legal_basis: r.get(1)?,
                        subject_hash: r.get(2)?,
                        item_id_hash: r.get(3)?,
                        category: r.get(4)?,
                        reason_code: r.get(5)?,
                        deleted_at: r.get(6)?,
                    })
                })
                .am("tombstones query")?;
            rows.collect::<Result<Vec<_>, _>>().am("tombstone rows")
        })
    }
}
use crate::erase_key::destroy_slot;
use crate::erase_sync_copies::{CopyBanks, SyncErasure};
use crate::erasure_plan::{ErasurePlan, names_request_bank, persona_banks, require_denied_slot};
use crate::model::ItemIdentity;
use crate::sealed_copies::{blank_sqlite, clear_other_keys_sqlite, sealed_copy_banks_sqlite};
use crate::sqlite_erase_fan_out::fan_out_banks;
use crate::sqlite_erase_notes::purge_notes;
use crate::sqlite_erase_purge::{
    bank_has_persona_context, purge_bank, purge_persona_context, select_items,
    write_persona_erase_tombstone,
};
use crate::sqlite_erase_slot::{ErasureSlot, close_shared};
use crate::sqlite_erase_triples::{owned_copy_banks, purge_sync_copies};
use crate::subject_slot::begin_subject_write;
use clio_types::{AmError, ErrorCode};
use rusqlite::Connection;

impl ComplianceStore for SqliteStore {
    fn list_subject_items(
        &self,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<Vec<ItemIdentity>, AmError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, category, epistemic_kind FROM items
                     WHERE bank_id = ?1 AND subject_id = ?2 ORDER BY id",
                )
                .am("erase list prepare")?;
            let rows = stmt
                .query_map(params![bank_id, subject_id], |r| {
                    Ok(ItemIdentity {
                        item_id: r.get(0)?,
                        category: r.get(1)?,
                        epistemic_kind: r.get(2)?,
                    })
                })
                .am("erase list query")?;
            rows.collect::<Result<Vec<_>, _>>().am("erase list rows")
        })
    }

    fn erase_subject(&self, spec: &SubjectEraseSpec<'_>) -> Result<SubjectEraseOutcome, AmError> {
        self.erase_subject_noting_key(spec, &mut false)
    }

    fn erase_subject_noting_key(
        &self,
        spec: &SubjectEraseSpec<'_>,
        key_destroyed: &mut bool,
    ) -> Result<SubjectEraseOutcome, AmError> {
        validate_spec(spec, self.kms().as_ref())?;
        self.with_secure_delete(|conn| erase_subject_tx(self, conn, spec, key_destroyed))
    }

    fn erasure_plan(
        &self,
        bank_id: &str,
        subject_id: &str,
        banks: &[String],
    ) -> Result<ErasurePlan, AmError> {
        self.plan_erasure(bank_id, subject_id, banks)
    }

    fn check_erasure(
        &self,
        subject_id: &str,
        slot: &str,
        banks: Option<&[String]>,
    ) -> Result<(), AmError> {
        let kms = self.kms.as_ref();
        crate::bank_slot::refuse_bank_slot(kms, subject_id)?;
        self.with_conn(|conn| {
            ErasureSlot::named(conn, subject_id, slot.to_owned())?
                .require_erasable(conn, kms, subject_id, banks)
        })
    }

    fn close_shared_slot(
        &self,
        subject_id: &str,
        banks: &[String],
        deleted_at: &str,
        key_destroyed: &mut bool,
    ) -> Result<(), AmError> {
        let kms = self.kms.as_ref();
        self.with_secure_delete(|conn| {
            close_shared(kms, conn, subject_id, banks, deleted_at, key_destroyed)
        })
    }

    fn subject_dek_destroyed(&self, bank_id: &str, subject_id: &str) -> Result<bool, AmError> {
        let slot = self.with_conn(|conn| ErasureSlot::resolve(conn, bank_id, subject_id))?;
        self.kms.dek_destroyed(&slot.slot)
    }

    fn read_tombstones(
        &self,
        bank_id: &str,
        request_id: &str,
    ) -> Result<Vec<ComplianceTombstoneView>, AmError> {
        self.tombstones_where(
            "bank_id = ?1 AND request_id = ?2",
            params![bank_id, request_id],
        )
    }

    fn list_tombstones(&self, bank_id: &str) -> Result<Vec<ComplianceTombstoneView>, AmError> {
        self.tombstones_where("bank_id = ?1", params![bank_id])
    }
}

/// Read the connection's current `secure_delete` setting.
pub(crate) fn read_secure_delete(conn: &Connection) -> Result<bool, AmError> {
    let raw: i64 = conn
        .query_row("PRAGMA secure_delete", [], |r| r.get(0))
        .am("erase read secure_delete")?;
    Ok(raw != 0)
}

/// Restore a previously read `secure_delete` setting.
pub(crate) fn write_secure_delete(conn: &Connection, on: bool) -> Result<(), AmError> {
    conn.execute_batch(if on {
        "PRAGMA secure_delete = ON"
    } else {
        "PRAGMA secure_delete = OFF"
    })
    .am("erase restore secure_delete")
}

/// The erasure transactions' body, run with the connection's `secure_delete`
/// enabled by the caller.
#[allow(clippy::too_many_lines)]
fn erase_subject_tx(
    store: &SqliteStore,
    conn: &mut Connection,
    spec: &SubjectEraseSpec<'_>,
    key_destroyed: &mut bool,
) -> Result<SubjectEraseOutcome, AmError> {
    let tx = begin_subject_write(conn, "erase begin")?;
    let key = ErasureSlot::resolve(&tx, spec.bank_id, spec.subject_id)?;
    require_denied_slot(spec.slot, &key.slot)?;
    key.require_erasable(&tx, store.kms.as_ref(), spec.subject_id, spec.banks)?;
    let items = select_items(&tx, spec.bank_id, spec.subject_id)?;
    let subject_banks = key.banks(&tx, &["items"], spec.subject_id)?;
    let belief_banks = key.banks(&tx, &["beliefs"], spec.subject_id)?;
    let holds_beliefs = belief_banks.iter().any(|bank| bank == spec.bank_id);
    // Persona context is bank-scoped and carries no subject
    // attribution: when the subject has neither items nor a key, its
    // bank's persona context rows are still erasable content (fail
    // closed) so the verified erasure can purge them.
    let persona_context = names_request_bank(spec) && bank_has_persona_context(&tx, spec.bank_id)?;
    // A dead-letter envelope whose plaintext the subject owns is erasable
    // content even with no other row of the subject here: the purge below
    // blanks it and the shred marker refuses later writes. So are a key in the
    // slot and a copy sealed under it, in any bank. Nothing else outside the
    // requesting bank decides: a subject that another bank holds under a slot of
    // its own is answered like an unknown one.
    let own_copies = CopyBanks::Only(spec.bank_id.to_owned());
    if items.is_empty()
        && !holds_beliefs
        && !key.key_exists
        && !persona_context
        && !store.kms.dek_held(&key.slot)?
        && owned_copy_banks(&tx, &own_copies, spec.subject_id)?.is_empty()
        && sealed_copy_banks_sqlite(&tx, &key.slot)?.is_empty()
    {
        return Err(AmError::new(
            ErrorCode::NotFound,
            format!("no rows for subject `{}` in bank", spec.subject_id),
        ));
    }

    // The slot covers more than one bank when it is the shared one: fan the
    // derived-structure purge out to every other bank that holds the subject's
    // items or beliefs under it.
    let mut sync = SyncErasure::new(spec.subject_id);
    sync.banks = key.copy_banks(&tx, spec.bank_id, spec.subject_id)?;
    let mut all_rows = items;
    let mut purge = purge_bank(&tx, spec.bank_id, &all_rows, &mut sync)?;
    clear_other_keys_sqlite(&tx, &key.slot, spec.bank_id, spec.subject_id)?;
    for bank in fan_out_banks(spec.bank_id, &subject_banks, &belief_banks) {
        let rows = select_items(&tx, &bank, spec.subject_id)?;
        purge.absorb(purge_bank(&tx, &bank, &rows, &mut sync)?);
        clear_other_keys_sqlite(&tx, &key.slot, &bank, spec.subject_id)?;
        all_rows.extend(rows);
    }
    // The sync journal and the dead-letter quarantine hold their own copies of
    // the purged records' payloads, some sealed under this node's journal DEK,
    // which no data-subject erasure destroys. Blank them while the erased ids
    // are still in hand.
    purge_sync_copies(&tx, &sync)?;
    // A copy sealed under the slot itself is found by its envelope, also in a bank
    // that has moved to a slot of its own: no key opens it from now on.
    blank_sqlite(&tx, &key.slot)?;
    purge_notes(&tx, &sync, spec.bank_id)?;

    // Persona context is bank-scoped (persona rows carry no subject
    // attribution): purge it in the banks `persona_banks` names. A bank whose
    // purge destroyed persona content gets a bank-level
    // persona erase tombstone so later persona writes into it fail closed
    // instead of resurrecting the purged context (persona rows cannot
    // name the erased subject); a bank with nothing purged has no
    // purged context to resurrect, so it stays writable.
    let mut persona_rows = 0;
    for bank in &persona_banks(spec, subject_banks) {
        let bank_rows = purge_persona_context(&tx, bank)?;
        if bank_rows > 0 {
            write_persona_erase_tombstone(&tx, bank, spec.deleted_at)?;
        }
        persona_rows += bank_rows;
    }

    key.mark_shredded(&tx, spec.subject_id, spec.deleted_at)?;
    // The purge and the shred marker commit before the irreversible step that
    // follows them, so a crash inside the KMS destroy leaves the subject closed
    // for writes instead of leaving a destroyed key and no marker.
    tx.commit().am("erase purge commit")?;

    destroy_slot(
        store.kms.as_ref(),
        &key.slot,
        key.already_shredded,
        key_destroyed,
    )?;

    // The tombstone rows and the audit row commit only after the destroy. A
    // repeat adds only the rows no earlier attempt of the request committed.
    let tx = begin_subject_write(conn, "erase ledger begin")?;

    let subject_hash = sha256_hex(spec.salt, spec.subject_id);
    let mut item_ids = Vec::with_capacity(all_rows.len());
    let mut item_hashes = Vec::with_capacity(all_rows.len());
    let mut categories: Vec<String> = Vec::new();
    let mut tombstones = 0usize;
    for row in &all_rows {
        let item_hash = sha256_hex(spec.salt, &row.item_id);
        tombstones += insert_tombstone(
            &tx,
            spec,
            &subject_hash,
            Some(&item_hash),
            row.category.as_deref(),
        )?;
        if let Some(cat) = &row.category
            && !categories.contains(cat)
        {
            categories.push(cat.clone());
        }
        item_ids.push(row.item_id.clone());
        item_hashes.push(item_hash);
    }
    if all_rows.is_empty() {
        tombstones += insert_tombstone(&tx, spec, &subject_hash, None, None)?;
    }
    let detail = serde_json::json!({
        "request_id": spec.request_id,
        "subject_hash": subject_hash,
        "reason_code": spec.reason_code,
        "items": all_rows.len(),
        "triples_purged": purge.triples,
        "persona_context_rows": persona_rows,
        "persona_context_rows_scope": "this erasure attempt"
    })
    .to_string();
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, actor, detail_json, created_at
         ) SELECT ?1, ?2, 'compliance_erase', NULL, 'system', ?3, ?4
         WHERE NOT EXISTS (
            SELECT 1 FROM audit_events WHERE bank_id = ?2 AND id IN (?1, ?5))",
        params![
            audit_id(spec.bank_id, spec.request_id, &subject_hash),
            spec.bank_id,
            detail,
            spec.deleted_at,
            old_audit_id(spec.request_id, &subject_hash),
        ],
    )
    .am("erase audit")?;
    tx.commit().am("erase commit")?;

    Ok(SubjectEraseOutcome {
        item_ids,
        categories,
        item_hashes,
        subject_hash,
        vectors_purged: purge.vectors,
        assoc_edges_purged: purge.edges,
        memtree_nodes_purged: purge.memtree,
        triples_purged: purge.triples,
        derived_items_purged: purge.derived_items.len(),
        persona_context_rows_purged: persona_rows,
        tombstones_written: tombstones,
    })
}

/// Insert one tombstone, unless the ledger of the request in this bank has it:
/// the row of the item, or for the subject any row. The columns decide, so a row
/// an earlier build named differently counts. Returns the rows inserted.
fn insert_tombstone(
    tx: &rusqlite::Transaction<'_>,
    spec: &SubjectEraseSpec<'_>,
    subject_hash: &str,
    item_hash: Option<&str>,
    category: Option<&str>,
) -> Result<usize, AmError> {
    tx.execute(
        "INSERT INTO compliance_tombstones (
            id, bank_id, request_id, legal_basis, subject_hash, item_id_hash,
            category, reason_code, deleted_at
         ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
         WHERE NOT EXISTS (
            SELECT 1 FROM compliance_tombstones
            WHERE bank_id = ?2 AND request_id = ?3 AND subject_hash = ?5
              AND (?6 IS NULL OR item_id_hash = ?6))",
        params![
            tombstone_id(spec.bank_id, spec.request_id, subject_hash, item_hash),
            spec.bank_id,
            spec.request_id,
            spec.legal_basis,
            subject_hash,
            item_hash,
            category,
            spec.reason_code,
            spec.deleted_at,
        ],
    )
    .am("tombstone insert")
}

#[cfg(test)]
#[path = "sqlite_erase_tests.rs"]
mod sqlite_erase_tests;
