// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres compliance-erasure transactions:
//! the derived-row purge and shred marker that commit first, the DEK
//! destruction that follows them, and the content-free tombstone insert.
//!
//! ## Owns
//! - `ComplianceStore` implementation for [`PostgresStore`]
//! - The Postgres erasure split: the purge and shred marker commit, then the
//!   DEK destruction, then the tombstones and audit row
//! - The repeat of a transaction that Postgres aborts for a concurrent write
//! - The bank-level persona erase tombstone and per-bank advisory lock taken
//!   for every bank whose persona content this erasure purges (fail-closes
//!   later persona writes)
//! - Fan-out of the derived-structure purge to the banks on the erased slot,
//!   which commits before the DEK is destroyed
//!
//! ## Does not own
//! - Erasure authorization/confirmation or telemetry (`clio-compliance`)
//! - The derived-row purge SQL (`postgres_erase::derived_purge`) or the
//!   persona-context purge SQL (`postgres_erase::persona_purge`)
//! - The slot in use and the banks it covers (`postgres_erase::slot`)
//! - SQLite parity (see `sqlite_erase`)
//!
//! ## Boundary
//!
//! Changes to the Postgres erasure transaction ordering should normally
//! require changes here. Changes to the compatibility store contract should
//! require `compliance_store`.
//!
//! Keep this module focused on the Postgres erasure transaction.

use crate::compliance_store::{
    BankPurge, ComplianceStore, ComplianceTombstoneView, EraseRow, SubjectEraseOutcome,
    SubjectEraseSpec, validate_spec,
};
use crate::dek::DekProvider;
use crate::distilled_source_guard::lock_unit_writes;
use crate::erase_hash::sha256_hex;
use crate::erase_key::destroy_slot;
use crate::erase_ledger::{audit_id, old_audit_id};
use crate::erasure_plan::{
    ErasurePlan, FoundContent, not_found, persona_banks, require_denied_slot, takes_values,
};
use crate::late_copy::await_unnamed_copies;
use crate::migrate::IntoAmError;
use crate::model::ItemIdentity;
use crate::postgres::PostgresStore;
use crate::postgres_erase::derived_purge::{purge_bank, select_items};
use crate::postgres_erase::note_purge::{purge_lost_belief_notes, purge_notes};
use crate::postgres_erase::persona_purge::{
    lock_persona_erase, purge_continuous_values, purge_persona_content,
    write_persona_erase_tombstone,
};
use crate::postgres_erase::slot::{ErasureSlot, banks_on_slot, close_shared};
use crate::postgres_erase::tombstone::insert_tombstone;
use crate::postgres_erase::triple_purge::{purge_sync_copies, sync_erasure};
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::slot_in_use_postgres;
use crate::sealed_copies::{blank_postgres, clear_other_keys_postgres};
use clio_types::{AmError, ErrorCode};
use postgres::GenericClient;

mod derived_purge;
pub(crate) mod note_purge;
mod persona_purge;
mod slot;
mod tombstone;
pub(crate) mod triple_purge;

#[cfg(test)]
#[path = "postgres_erase_tests.rs"]
mod postgres_erase_tests;

#[cfg(test)]
#[path = "postgres_erase_retry_tests.rs"]
mod postgres_erase_retry_tests;

#[cfg(test)]
#[path = "postgres_erase_crash_window_tests.rs"]
mod postgres_erase_crash_window_tests;

/// How often an erasure runs one of its transactions before it gives up.
const MAX_ATTEMPTS: usize = 5;

/// Run one transaction of an erasure, and run it again when Postgres aborts it
/// for a deadlock or a serialization failure with a concurrent write.
///
/// A repeat is safe because `attempt` is one whole transaction: an aborted one
/// left nothing behind, and the next reads everything again. The key destruction
/// is never part of an attempt; it runs once, after the purge has committed. A
/// lost connection is another error and is not repeated, because its commit can
/// have succeeded.
fn retry_aborted<T>(mut attempt: impl FnMut() -> Result<T, AmError>) -> Result<T, AmError> {
    for _ in 1..MAX_ATTEMPTS {
        match attempt() {
            Err(err) if err.code == ErrorCode::StorageBusy => {}
            done => return done,
        }
    }
    attempt()
}

/// What the committed purge of one erasure removed.
struct PurgedSubject {
    key: ErasureSlot,
    rows: Vec<EraseRow>,
    purge: BankPurge,
    persona_rows: usize,
}

/// The purge transaction: every derived row and copy, then the shred marker.
fn purge_subject(
    kms: &dyn DekProvider,
    client: &mut impl GenericClient,
    spec: &SubjectEraseSpec<'_>,
) -> Result<PurgedSubject, AmError> {
    let mut tx = client.transaction().am("erase begin")?;
    let key = ErasureSlot::lock(&mut tx, spec.bank_id, spec.subject_id)?;
    require_denied_slot(spec.slot, &key.slot)?;
    key.require_erasable(&mut tx, kms, spec.subject_id, spec.banks)?;
    // A caller that decided about the values of the bank has found content already,
    // and an earlier run of its request can have deleted that content.
    let decided = spec.slot.is_some() && takes_values(spec);
    if !decided
        && !key.finds(
            &mut tx,
            kms,
            spec.bank_id,
            spec.subject_id,
            takes_values(spec),
        )?
    {
        return Err(not_found(spec.subject_id));
    }
    let mut all_rows = select_items(&mut tx, spec.bank_id, spec.subject_id)?;
    let subject_banks = banks_on_slot(&mut tx, &key.slot, &["items"], spec.subject_id)?;
    let belief_banks = banks_on_slot(&mut tx, &key.slot, &["beliefs"], spec.subject_id)?;

    // Before any item row is locked: a unit that is being written is waited
    // for, so the purge below finds it.
    let banks = subject_banks.iter().chain(&belief_banks);
    let banks = banks.map(String::as_str).chain([spec.bank_id]).collect();
    lock_unit_writes(&mut tx, &banks)?;
    // So is a sync copy that names no subject.
    await_unnamed_copies(&mut tx)?;

    // The slot covers more than one bank when it is the shared one: fan
    // the derived-structure purge out to every other bank that holds the
    // subject's items or beliefs under it.
    let mut sync = sync_erasure(&mut tx, kms, spec.subject_id)?;
    sync.banks = key.copy_banks(&mut tx, spec.bank_id, spec.subject_id)?;
    let mut purge = purge_bank(&mut tx, spec.bank_id, &all_rows, &mut sync)?;
    clear_other_keys_postgres(&mut tx, &key.slot, spec.bank_id, spec.subject_id)?;
    let mut fan_out: Vec<String> = subject_banks
        .iter()
        .chain(&belief_banks)
        .filter(|bank| bank.as_str() != spec.bank_id)
        .cloned()
        .collect();
    fan_out.sort();
    fan_out.dedup();
    for bank in &fan_out {
        let rows = select_items(&mut tx, bank, spec.subject_id)?;
        purge.absorb(purge_bank(&mut tx, bank, &rows, &mut sync)?);
        clear_other_keys_postgres(&mut tx, &key.slot, bank, spec.subject_id)?;
        all_rows.extend(rows);
    }
    // The sync journal and the dead-letter quarantine hold their own
    // copies of the purged records' payloads, some sealed under this
    // node's journal DEK, which no data-subject erasure destroys. Blank
    // them while the erased ids are still in hand.
    purge_sync_copies(&mut tx, &sync)?;
    // A copy sealed under the slot itself is found by its envelope, also
    // in a bank that has moved to a slot of its own: no key opens it from
    // now on.
    blank_postgres(&mut tx, &key.slot)?;
    let persona_banks = persona_banks(spec, subject_banks);
    // A persona write holds the lock of its bank to its commit, so the audit row it
    // stores beside is one of the notes the next step finds.
    for bank in &persona_banks {
        lock_persona_erase(&mut tx, bank)?;
    }
    purge_notes(&mut tx, &sync, spec.bank_id)?;
    if key.already_shredded {
        purge_lost_belief_notes(&mut tx, &sync.banks)?;
    }

    // Persona rows and continuous attribute values are bank-scoped (they
    // carry no subject attribution): purge them in the banks
    // `persona_banks` names, in their order. Each bank is serialized under its
    // `persona-erase` advisory lock above, so a concurrent persona
    // write transaction for that bank commits (or fails closed on the
    // tombstone) before this erase purges it;
    // each purged bank then gets a bank-level persona erase tombstone
    // so later persona writes into it fail closed instead of
    // resurrecting the purged content (persona rows cannot name the
    // erased subject).
    let mut persona_rows = 0usize;
    for bank in &persona_banks {
        purge_continuous_values(&mut tx, bank)?;
        let bank_rows = purge_persona_content(&mut tx, bank)?;
        // Tombstone only a bank whose purge destroyed persona content:
        // nothing purged leaves no purged content to resurrect, so the
        // bank stays writable for later persona rows.
        if bank_rows > 0 {
            write_persona_erase_tombstone(&mut tx, bank, spec.deleted_at)?;
        }
        persona_rows += bank_rows;
    }

    key.mark_shredded(&mut tx, spec.subject_id, spec.deleted_at)?;
    // The purge and the shred marker commit before the irreversible
    // step that follows them, so a crash inside the KMS destroy leaves
    // the subject closed for writes instead of leaving a destroyed key
    // and no marker. The committed marker is also what suppresses every
    // later subject-keyed write.
    tx.commit().am("erase purge commit")?;
    Ok(PurgedSubject {
        key,
        rows: all_rows,
        purge,
        persona_rows,
    })
}

/// The ledger transaction: the tombstones and the audit row.
fn write_ledger(
    client: &mut impl GenericClient,
    spec: &SubjectEraseSpec<'_>,
    purged: &PurgedSubject,
) -> Result<SubjectEraseOutcome, AmError> {
    let PurgedSubject { rows, purge, .. } = purged;
    let mut tx = client.transaction().am("erase ledger begin")?;
    lock_subject_write_tx(&mut tx, spec.subject_id)?;

    let subject_hash = sha256_hex(spec.salt, spec.subject_id);
    let mut item_ids = Vec::with_capacity(rows.len());
    let mut item_hashes = Vec::with_capacity(rows.len());
    let mut categories: Vec<String> = Vec::new();
    let mut tombstones = 0usize;
    for row in rows {
        let item_hash = sha256_hex(spec.salt, &row.item_id);
        tombstones += insert_tombstone(
            &mut tx,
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
    if rows.is_empty() {
        tombstones += insert_tombstone(&mut tx, spec, &subject_hash, None, None)?;
    }
    let detail = serde_json::json!({
        "request_id": spec.request_id,
        "subject_hash": subject_hash,
        "reason_code": spec.reason_code,
        "items": rows.len(),
        "triples_purged": purge.triples,
        "persona_context_rows": purged.persona_rows,
        "persona_context_rows_scope": "this erasure attempt"
    })
    .to_string();
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, actor, detail_json, created_at
         ) SELECT $1, $2, 'compliance_erase', NULL, 'system', $3, $4
         WHERE NOT EXISTS (
            SELECT 1 FROM audit_events WHERE bank_id = $2 AND id IN ($1, $5))",
        &[
            &audit_id(spec.bank_id, spec.request_id, &subject_hash),
            &spec.bank_id,
            &detail,
            &spec.deleted_at,
            &old_audit_id(spec.request_id, &subject_hash),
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
        persona_context_rows_purged: purged.persona_rows,
        tombstones_written: tombstones,
    })
}

impl ComplianceStore for PostgresStore {
    fn list_subject_items(
        &self,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<Vec<ItemIdentity>, AmError> {
        self.with_client(|client| {
            let rows = client
                .query(
                    "SELECT id, category, epistemic_kind FROM items
                     WHERE bank_id = $1 AND subject_id = $2 ORDER BY id",
                    &[&bank_id, &subject_id],
                )
                .am("erase list")?;
            Ok(rows
                .iter()
                .map(|r| ItemIdentity {
                    item_id: r.get(0),
                    category: r.get(1),
                    epistemic_kind: r.get(2),
                })
                .collect())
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
        let kms = self.kms.as_ref();
        validate_spec(spec, kms)?;
        self.with_client(|client| {
            let purged = retry_aborted(|| purge_subject(kms, client, spec))?;
            let key = &purged.key;
            destroy_slot(kms, &key.slot, key.already_shredded, key_destroyed)?;
            retry_aborted(|| write_ledger(client, spec, &purged))
        })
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
        self.with_client(|client| {
            ErasureSlot::named(client, subject_id, slot.to_owned())?
                .require_erasable(client, kms, subject_id, banks)
        })
    }

    fn check_found(
        &self,
        bank_id: &str,
        subject_id: &str,
        request_bank: &str,
        allow_unknown: bool,
    ) -> Result<FoundContent, AmError> {
        let kms = self.kms.as_ref();
        self.with_client(|client| {
            let mut tx = client.transaction().am("erase check begin")?;
            let names = [bank_id, subject_id, request_bank];
            ErasureSlot::lock(&mut tx, bank_id, subject_id)?.found(
                &mut tx,
                kms,
                names,
                allow_unknown,
            )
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
        self.with_client(|client| {
            close_shared(kms, client, subject_id, banks, deleted_at, key_destroyed)
        })
    }

    fn subject_dek_destroyed(&self, bank_id: &str, subject_id: &str) -> Result<bool, AmError> {
        let slot = self.with_client(|client| slot_in_use_postgres(client, bank_id, subject_id))?;
        self.kms.dek_destroyed(&slot)
    }

    fn read_tombstones(
        &self,
        bank_id: &str,
        request_id: &str,
    ) -> Result<Vec<ComplianceTombstoneView>, AmError> {
        crate::postgres_erase_read::tombstones_where(
            self,
            "bank_id = $1 AND request_id = $2",
            &[&bank_id, &request_id],
        )
    }

    fn list_tombstones(&self, bank_id: &str) -> Result<Vec<ComplianceTombstoneView>, AmError> {
        crate::postgres_erase_read::tombstones_where(self, "bank_id = $1", &[&bank_id])
    }
}
