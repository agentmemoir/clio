// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite compliance purge of SPO triple
//! rows and of the sync-derived copies of the same triple payloads.
//!
//! ## Owns
//! - Deleting the `triples` rows carried by an erased (or content-cleared) item
//! - Blanking the sync-journal payloads and dead-letter envelopes that still
//!   hold an erased record's content (triples, items, edges, tasks, failures,
//!   beliefs)
//!
//! ## Does not own
//! - The rest of the derived-row purge (`sqlite_erase_purge`)
//! - The erasure transaction, DEK shredding, and tombstones (`sqlite_erase`)
//! - Postgres parity (see `postgres_erase::triple_purge`)
//!
//! ## Boundary
//!
//! Changes to which triple rows or triple payload copies the erasure destroys
//! should normally require changes here. Changes to the erasure transaction
//! ordering should require `sqlite_erase`.

use crate::compliance_store::PurgedTriples;
use crate::erase_sync_copies::{ERASED_SYNC_PAYLOAD, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::params;

/// Delete the SPO triple rows carried by one item (issue 20).
///
/// A triple row holds two different things. The asserted VALUE is sealed under
/// the carrier item's subject DEK, so crypto-shredding that DEK already makes it
/// unreadable. The `subject` + `predicate` identity key is plaintext by
/// requirement makes it the supersession identity, backed by the
/// `triples_open_uniq` index — so shredding the DEK leaves it perfectly
/// readable. Deleting the row is what makes the recorded erasure attestation
/// true instead of merely reported.
///
/// Returns the deleted row count and ids.
pub(crate) fn purge_item_triples(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<PurgedTriples, AmError> {
    let ids = {
        let mut stmt = tx
            .prepare("SELECT id FROM triples WHERE bank_id = ?1 AND item_id = ?2 ORDER BY id")
            .am("erase triples select")?;
        let rows = stmt
            .query_map(params![bank_id, item_id], |r| r.get::<_, String>(0))
            .am("erase triples query")?;
        rows.collect::<Result<Vec<_>, _>>()
            .am("erase triples rows")?
    };
    if ids.is_empty() {
        return Ok(PurgedTriples::default());
    }
    tx.execute(
        "DELETE FROM triples WHERE bank_id = ?1 AND item_id = ?2",
        params![bank_id, item_id],
    )
    .am("erase triples")?;
    Ok(PurgedTriples {
        rows: ids.len(),
        ids,
    })
}

/// Blank the sync-derived copies of every record an erasure destroyed.
///
/// The journal seals a payload under the subject DEK only when the payload
/// names its subject; a triple or an edge payload falls back to the node-local
/// journal DEK, which no data-subject erasure destroys, and a client-encrypted
/// row carries client ciphertext that the sync key still opens. The
/// dead-letter quarantine stores the whole mutation envelope verbatim on top of
/// that. So every journal row that names an erased record, and every
/// dead-letter envelope in any bank that names one or whose content the erased
/// subject owns, is blanked here (see [`SyncErasure`]).
///
/// Both rows keep their bookkeeping columns so sync's own replay and ack
/// accounting stay sane; only the payload is replaced with
/// [`ERASED_SYNC_PAYLOAD`], which a pull skips. Returns the number of journal
/// and dead-letter rows blanked.
pub(crate) fn purge_sync_copies(
    tx: &rusqlite::Transaction<'_>,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0usize;
    for (bank_id, kind, id) in &erasure.entities {
        purged += tx
            .execute(
                "UPDATE sync_mutations SET content_sealed = ?4, encrypted = 0
                 WHERE bank_id = ?1 AND entity_kind = ?2 AND entity_id = ?3",
                params![bank_id, kind, id, ERASED_SYNC_PAYLOAD],
            )
            .am("erase sync journal")?;
    }
    purged += purge_dead_letter_copies(tx, erasure)?;
    Ok(purged)
}

/// Whether any dead-letter envelope, in any bank, holds plaintext content the
/// subject owns. Such a copy is erasable content even when the subject has no
/// other row here: a refused peer write leaves only the quarantined envelope.
pub(crate) fn dead_letter_holds_subject(
    tx: &rusqlite::Transaction<'_>,
    subject_id: &str,
) -> Result<bool, AmError> {
    let erasure = SyncErasure::new(subject_id);
    let mut stmt = tx
        .prepare("SELECT bank_id, envelope_json FROM sync_dead_letter")
        .am("erase dead letter probe prepare")?;
    let mut rows = stmt.query([]).am("erase dead letter probe query")?;
    while let Some(row) = rows.next().am("erase dead letter probe row")? {
        let bank_id: String = row.get(0).am("erase dead letter probe bank")?;
        let envelope: String = row.get(1).am("erase dead letter probe envelope")?;
        if erasure.names_envelope(&bank_id, &envelope) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Blank the dead-letter envelopes, in every bank, that hold erased content.
///
/// A quarantined copy can sit in a bank that holds no live row of the subject
/// (a refused mutation never wrote one), so every bank is read.
/// `sync_dead_letter` has no `entity_kind` or `entity_id` column, so the match
/// is a Rust-side envelope parse. Returns the number of envelopes blanked.
fn purge_dead_letter_copies(
    tx: &rusqlite::Transaction<'_>,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let rows = {
        let mut stmt = tx
            .prepare("SELECT sync_mutation_id, bank_id, envelope_json FROM sync_dead_letter")
            .am("erase dead letter prepare")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .am("erase dead letter query")?;
        rows.collect::<Result<Vec<_>, _>>()
            .am("erase dead letter rows")?
    };
    let mut purged = 0usize;
    for (mutation_id, bank_id, envelope) in rows {
        if erasure.names_envelope(&bank_id, &envelope) {
            purged += tx
                .execute(
                    "UPDATE sync_dead_letter SET envelope_json = ?2 WHERE sync_mutation_id = ?1",
                    params![mutation_id, ERASED_SYNC_PAYLOAD],
                )
                .am("erase dead letter blank")?;
        }
    }
    Ok(purged)
}

#[cfg(test)]
#[path = "sqlite_erase_triples_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sqlite_erase_triples_seal_erase_tests.rs"]
pub(crate) mod sqlite_erase_triples_seal_erase_tests;
