// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite compliance-erasure purge SQL:
//! selecting erased rows and deleting derived index rows per bank.
//!
//! ## Owns
//! - SQLite item selection for erasure
//! - The SQLite derived-row purge orchestration (FTS/outbox, assoc edges,
//!   MemTree); the vector leg routes through the seam (`vector_backend`)
//! - The SQLite purge of the persona content of a bank, including its
//!   sync-derived copies (journal payload, dead-letter envelope), and of the
//!   values of its continuous attributes
//! - The SQLite check for that content and the bank-level `persona_erase_tombstones`
//!   write that fail-closes later persona writes into an erased bank
//! - Cross-bank fan-out helper for the derived-structure purge
//!
//! ## Does not own
//! - The reads that name the items built from an erased one
//!   (`distilled_referrer_rows`)
//! - The SPO triple-row purge and its sync-derived copies (`sqlite_erase_triples`)
//! - The erasure transaction orchestration and tombstone writes (`sqlite_erase`)
//! - The vector-table delete SQL (`vector_backend`)
//! - Postgres parity (see `postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to the SQLite erasure purge SQL should normally require changes here.
//! Changes to transaction ordering or tombstones should require `sqlite_erase`.
//!
//! Keep this module focused on the SQLite erasure purge SQL.

use crate::compliance_store::{BankPurge, EraseRow, PurgedTriples};
use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL, EMPTY_PERSONA_JOURNAL, PERSONA_JOURNAL};
use crate::distilled_referrer_rows::distilled_referrers_sqlite;
use crate::erase_notes::{
    BLANK_PERSONA_CONFLICTS, CONTINUOUS_TABLES, OBSERVATION_ROWS, holds_bank_values, holds_value,
    name_trigger_remedy,
};
use crate::erase_sync_copies::{KIND_ASSOC, KIND_BELIEF, KIND_ITEM, KIND_TRIPLE, SyncErasure};
use crate::migrate::IntoAmError;
use crate::sqlite_erase_notes::detail_without_values;
use crate::sqlite_erase_records::{delete_item_edges, purge_beliefs, purge_item_records};
use crate::sqlite_erase_triples::purge_item_triples;
use crate::vector_backend;
use clio_types::AmError;
use rusqlite::params;

/// Item rows (metadata only) for one subject in one bank.
pub(crate) fn select_items(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Vec<EraseRow>, AmError> {
    let mut stmt = tx
        .prepare(
            "SELECT id, category FROM items
             WHERE bank_id = ?1 AND subject_id = ?2 ORDER BY id",
        )
        .am("erase items prepare")?;
    let rows = stmt
        .query_map(params![bank_id, subject_id], |r| {
            Ok(EraseRow {
                item_id: r.get(0)?,
                category: r.get(1)?,
            })
        })
        .am("erase items query")?;
    rows.collect::<Result<Vec<_>, _>>().am("erase items rows")
}

/// Whether the bank holds content that names no subject: persona rows, or values
/// of its continuous attributes. They are bank-scoped, so they are erasable
/// content for any verified erasure in their bank: an erase that would
/// otherwise find nothing still proceeds to purge them.
///
/// Persona content lives in more places than the live persona rows: the
/// sync journal seals persona payloads in `sync_mutations.content_sealed` and
/// the dead-letter quarantine stores whole persona mutation envelopes in
/// `sync_dead_letter.envelope_json`. A bank whose only persona content is one
/// of those sync-derived copies is still a persona-bearing bank, so
/// both structures count here — the same rows [`purge_sync_persona_copies`]
/// blanks.
pub(crate) fn bank_has_unnamed_content(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
) -> Result<bool, AmError> {
    let stored: bool = tx
        .query_row(&holds_bank_values(), [bank_id], |r| r.get(0))
        .am("erase bank values probe")?;
    Ok(stored || dead_letter_has_persona(tx, bank_id)?)
}

/// Whether any of the bank's quarantined dead-letter envelopes carries a
/// persona mutation. The table has no `entity_kind` column, so the match is
/// the same Rust-side envelope parse the purge uses.
fn dead_letter_has_persona(tx: &rusqlite::Transaction<'_>, bank_id: &str) -> Result<bool, AmError> {
    let mut stmt = tx
        .prepare("SELECT envelope_json FROM sync_dead_letter WHERE bank_id = ?1")
        .am("erase persona dead letter count prepare")?;
    let mut rows = stmt
        .query(params![bank_id])
        .am("erase persona dead letter count query")?;
    while let Some(row) = rows.next().am("erase persona dead letter row")? {
        let envelope: String = row.get(0).am("erase persona dead letter value")?;
        if envelope_entity_kind(&envelope).as_deref() == Some("persona") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Record the bank-level persona erasure tombstone. Persona rows carry no
/// subject attribution, so the purge is bank-scoped; this tombstone is what
/// fail-closes later persona writes into the erased bank (the persona write
/// transactions probe it first and refuse with `ErasedSubject`).
pub(crate) fn write_persona_erase_tombstone(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    erased_at: &str,
) -> Result<(), AmError> {
    tx.execute(
        "INSERT INTO persona_erase_tombstones (bank_id, erased_at)
         VALUES (?1, ?2)
         ON CONFLICT(bank_id) DO UPDATE SET erased_at = excluded.erased_at",
        params![bank_id, erased_at],
    )
    .am("persona erase tombstone write")?;
    Ok(())
}

/// The `entity_kind` recorded inside a dead-letter envelope's mutation JSON.
pub(crate) fn envelope_entity_kind(envelope_json: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(envelope_json)
        .ok()?
        .get("entity_kind")?
        .as_str()
        .map(str::to_owned)
}

/// Purge the bank's sync-derived persona copies. Erasing a
/// subject must destroy every subject-owned derived copy of its content, not
/// only the live persona rows. Two sync structures hold such a copy:
///
/// - `sync_mutations.content_sealed` seals a plaintext persona payload under
///   the bank's own key slot (an earlier build used the fixed `sync-journal`
///   slot) for persona payloads — a slot a subject's erasure never
///   destroys, so the sealed context stays decryptable after the erase.
/// - `sync_dead_letter.envelope_json` stores the whole mutation envelope
///   verbatim, including the readable persona context string.
///
/// Persona content is bank-scoped (the persona rows carry no subject
/// attribution), so any verified erasure in the bank blanks these copies. The
/// rows and their bookkeeping columns survive (seq/status stay sane for sync's
/// own replay and ack accounting) and only the payloads are replaced with a
/// content-free marker, so no decryptable body remains. Returns the number of
/// rows blanked.
pub(crate) fn purge_sync_persona_copies(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
) -> Result<usize, AmError> {
    let mut purged = tx
        .execute(
            &format!("{BLANK_JOURNAL} WHERE bank_id = ?1 AND {PERSONA_JOURNAL}"),
            params![bank_id],
        )
        .am("erase sync journal persona")?;
    tx.execute(
        &format!("{BLANK_JOURNAL} WHERE bank_id = ?1 AND {EMPTY_PERSONA_JOURNAL}"),
        params![bank_id],
    )
    .am("erase sync journal persona key")?;
    // The dead-letter table stores the whole mutation envelope and has no
    // `entity_kind` column, so match the persona rows in Rust.
    let rows = {
        let mut stmt = tx
            .prepare(
                "SELECT sync_mutation_id, envelope_json FROM sync_dead_letter
                 WHERE bank_id = ?1",
            )
            .am("erase sync dead letter prepare")?;
        stmt.query_map(params![bank_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .am("erase sync dead letter query")?
        .collect::<Result<Vec<_>, _>>()
        .am("erase sync dead letter rows")?
    };
    for (id, envelope) in rows {
        if envelope_entity_kind(&envelope).as_deref() == Some("persona") {
            purged += tx
                .execute(
                    &format!("{BLANK_DEAD_LETTER} WHERE bank_id = ?1 AND sync_mutation_id = ?2"),
                    params![bank_id, id],
                )
                .am("erase sync dead letter blank")?;
        }
    }
    // Not counted: a conflict holds the key alone, no context.
    tx.execute(BLANK_PERSONA_CONFLICTS, params![bank_id])
        .am("erase persona conflicts")?;
    Ok(purged)
}

/// Purge the bank's persona content: persona rows are bank-scoped with no
/// finer subject attribution, so any verified erasure in this bank deletes every
/// stable version and preference row in it. The sync-derived copies (the
/// sealed journal payload and the dead-letter envelope) are purged here too,
/// right where the erase transaction deletes the live rows (see
/// [`purge_sync_persona_copies`]). Returns the number of rows deleted or
/// blanked.
pub(crate) fn purge_persona_content(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
) -> Result<usize, AmError> {
    let mut purged = tx
        .execute(
            "DELETE FROM persona_stable_entries WHERE bank_id = ?1",
            params![bank_id],
        )
        .am("erase persona stable entries")?;
    purged += tx
        .execute(
            "DELETE FROM persona_preferences WHERE bank_id = ?1",
            params![bank_id],
        )
        .am("erase persona preferences")?;
    purged += purge_sync_persona_copies(tx, bank_id)?;
    Ok(purged)
}

/// Delete the values of the bank's continuous attributes, which are bank-scoped
/// too, and take them out of the audit rows of the observations. The attribute
/// stays declared, so the bank accepts new observations.
pub(crate) fn purge_continuous_values(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
) -> Result<(), AmError> {
    for table in CONTINUOUS_TABLES {
        tx.execute(
            &format!("DELETE FROM {table} WHERE bank_id = ?1"),
            params![bank_id],
        )
        .am("erase continuous values")?;
    }
    let rows: Vec<(String, String)> = tx
        .prepare(OBSERVATION_ROWS)
        .am("erase observation rows prepare")?
        .query_map([bank_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .am("erase observation rows query")?
        .collect::<Result<_, _>>()
        .am("erase observation rows")?;
    let update = format!(
        "UPDATE audit_events SET detail_json = {} WHERE id = ?1",
        detail_without_values()
    );
    for (id, detail) in &rows {
        if holds_value(detail) {
            tx.execute(&update, [id])
                .am("erase observation rows update")
                .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

/// Purge one bank's index rows for the subject's items and their distilled
/// referrers, their task and failure records, and the subject's beliefs, and
/// name every purged record in `sync` for the sync-copy purge.
pub(crate) fn purge_bank(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    items: &[EraseRow],
    sync: &mut SyncErasure,
) -> Result<BankPurge, AmError> {
    let erased_ids: Vec<String> = items.iter().map(|r| r.item_id.clone()).collect();
    let derived = distilled_referrers_sqlite(tx, bank_id, &erased_ids)?;
    let mut out = BankPurge {
        derived_items: derived.clone(),
        ..BankPurge::default()
    };
    sync.add(
        bank_id,
        KIND_ITEM,
        erased_ids.iter().chain(&derived).cloned(),
    );
    purge_item_records(tx, bank_id, erased_ids.iter().chain(&derived), sync)?;
    for row in items {
        out.vectors +=
            vector_backend::erase_vector_rows(tx, &row.item_id, bank_id, "erase vector")?;
        tx.execute(
            "DELETE FROM index_pending WHERE item_id = ?1 AND bank_id = ?2",
            params![row.item_id, bank_id],
        )
        .am("erase outbox")?;
        tx.execute(
            "DELETE FROM items_fts WHERE item_id = ?1",
            params![row.item_id],
        )
        .am("erase fts")?;
        let edges = delete_item_edges(tx, bank_id, &row.item_id)?;
        out.edges += edges.len();
        sync.add(bank_id, KIND_ASSOC, edges);
        let purged = purge_item_triples(tx, bank_id, &row.item_id)?;
        out.triples += purged.rows;
        sync.add(bank_id, KIND_TRIPLE, purged.ids);
    }
    for item_id in &derived {
        let (v, e, t) = purge_derived_item(tx, bank_id, item_id)?;
        out.vectors += v;
        out.edges += e.len();
        sync.add(bank_id, KIND_ASSOC, e);
        out.triples += t.rows;
        sync.add(bank_id, KIND_TRIPLE, t.ids);
    }
    out.memtree =
        crate::memtree_erasures::purge_sqlite(tx, bank_id, erased_ids.iter().chain(&derived))?;
    let beliefs = purge_beliefs(tx, bank_id, &sync.subject_id)?;
    sync.add(bank_id, KIND_BELIEF, beliefs);
    Ok(out)
}

/// Purge a derived item's index rows, its SPO triple rows, and its sealed content.
fn purge_derived_item(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<(usize, Vec<String>, PurgedTriples), AmError> {
    let vectors = vector_backend::erase_vector_rows(tx, item_id, bank_id, "erase derived vector")?;
    tx.execute(
        "DELETE FROM index_pending WHERE item_id = ?1 AND bank_id = ?2",
        params![item_id, bank_id],
    )
    .am("erase derived outbox")?;
    tx.execute("DELETE FROM items_fts WHERE item_id = ?1", params![item_id])
        .am("erase derived fts")?;
    let edges = delete_item_edges(tx, bank_id, item_id)?;
    let triples = purge_item_triples(tx, bank_id, item_id)?;
    tx.execute(
        "UPDATE items SET content_ciphertext = NULL WHERE id = ?1 AND bank_id = ?2",
        params![item_id, bank_id],
    )
    .am("erase derived content")?;
    Ok((vectors, edges, triples))
}

#[cfg(test)]
#[path = "sqlite_erase_purge_tests.rs"]
mod sqlite_erase_purge_tests;

#[cfg(test)]
#[path = "sqlite_erase_purge_values_tests.rs"]
mod sqlite_erase_purge_values_tests;
