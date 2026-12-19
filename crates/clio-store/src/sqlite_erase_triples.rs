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
use crate::erase_sync_copies::SyncErasure;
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

/// Blank the sync-derived copies of every record one bank's erasure destroyed.
///
/// The journal seals a payload under the subject DEK only when the payload
/// names its subject; a triple, an edge, and (before the nested-subject lookup)
/// a task or failure payload fall back to the node-local journal DEK, which no
/// data-subject erasure destroys. A client-encrypted row carries client
/// ciphertext that the sync key still opens. The dead-letter quarantine stores
/// the whole mutation envelope verbatim on top of that. So every journal row
/// that names an erased record, and every dead-letter envelope that names one
/// or carries the subject's content, is blanked here (see [`SyncErasure`]).
///
/// Both rows keep their bookkeeping columns so sync's own replay and ack
/// accounting stay sane; only the payload is replaced with a content-free
/// marker. Returns the number of journal and dead-letter rows blanked.
pub(crate) fn purge_sync_copies(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0usize;
    for (kind, id) in &erasure.entities {
        purged += tx
            .execute(
                "UPDATE sync_mutations SET content_sealed = NULL, encrypted = 0
                 WHERE bank_id = ?1 AND entity_kind = ?2 AND entity_id = ?3",
                params![bank_id, kind, id],
            )
            .am("erase sync journal")?;
    }
    purged += purge_dead_letter_copies(tx, bank_id, erasure)?;
    Ok(purged)
}

/// Blank the dead-letter envelopes that hold erased content.
///
/// `sync_dead_letter` has no `entity_kind` or `entity_id` column, so the match is
/// a Rust-side envelope parse. Returns the number of envelopes blanked.
fn purge_dead_letter_copies(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let rows = {
        let mut stmt = tx
            .prepare(
                "SELECT sync_mutation_id, envelope_json FROM sync_dead_letter WHERE bank_id = ?1",
            )
            .am("erase dead letter prepare")?;
        let rows = stmt
            .query_map(params![bank_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .am("erase dead letter query")?;
        rows.collect::<Result<Vec<_>, _>>()
            .am("erase dead letter rows")?
    };
    let mut purged = 0usize;
    for (mutation_id, envelope) in rows {
        if erasure.names_envelope(&envelope) {
            purged += tx
                .execute(
                    "UPDATE sync_dead_letter SET envelope_json = ?2 WHERE sync_mutation_id = ?1",
                    params![mutation_id, crate::sqlite_erase_purge::ERASED_SYNC_ENVELOPE],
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
