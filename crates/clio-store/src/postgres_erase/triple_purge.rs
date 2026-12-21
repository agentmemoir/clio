// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres compliance purge of SPO triple
//! rows and of the sync-derived copies of the same triple payloads.
//!
//! ## Owns
//! - Deleting the `triples` rows carried by an erased (or content-cleared) item
//! - Blanking the sync-journal payloads and dead-letter envelopes that still
//!   hold an erased record's content (triples, items, edges, tasks, failures,
//!   beliefs)
//!
//! ## Does not own
//! - The rest of the derived-row purge (`postgres_erase::derived_purge`)
//! - The erasure transaction, DEK shredding, and tombstones (`postgres_erase`)
//! - SQLite parity (see `crate::sqlite_erase_triples`)
//!
//! ## Boundary
//!
//! Changes to which triple rows or triple payload copies the erasure destroys
//! should normally require changes here. Changes to the erasure transaction
//! ordering should require `postgres_erase`.

use crate::compliance_store::PurgedTriples;
use crate::erase_sync_copies::{ERASED_SYNC_PAYLOAD, SyncErasure};
use crate::migrate::IntoAmError;
use clio_types::AmError;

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
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<PurgedTriples, AmError> {
    let rows = tx
        .query(
            "SELECT id FROM triples WHERE bank_id = $1 AND item_id = $2 ORDER BY id FOR UPDATE",
            &[&bank_id, &item_id],
        )
        .am("erase triples select")?;
    let ids: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
    if ids.is_empty() {
        return Ok(PurgedTriples::default());
    }
    tx.execute(
        "DELETE FROM triples WHERE bank_id = $1 AND item_id = $2",
        &[&bank_id, &item_id],
    )
    .am("erase triples")?;
    Ok(PurgedTriples {
        rows: ids.len(),
        ids,
    })
}

/// Whether any dead-letter envelope, in any bank, holds plaintext content the
/// subject owns. See `crate::sqlite_erase_triples::dead_letter_holds_subject`.
pub(crate) fn dead_letter_holds_subject(
    tx: &mut postgres::Transaction<'_>,
    subject_id: &str,
) -> Result<bool, AmError> {
    let erasure = SyncErasure::new(subject_id);
    Ok(tx
        .query("SELECT bank_id, envelope_json FROM sync_dead_letter", &[])
        .am("erase dead letter probe")?
        .iter()
        .any(|r| erasure.names_envelope(&r.get::<_, String>(0), &r.get::<_, String>(1))))
}

/// Blank the sync-derived copies of every record an erasure destroyed.
///
/// See `crate::sqlite_erase_triples::purge_sync_copies` for why each copy
/// outlives the subject DEK and why every bank's dead letters are read. Both
/// rows keep their bookkeeping columns so sync's own replay and ack accounting
/// stay sane; only the payload is replaced with [`ERASED_SYNC_PAYLOAD`], which
/// a pull skips. Returns the number of journal and dead-letter rows blanked.
pub(crate) fn purge_sync_copies(
    tx: &mut postgres::Transaction<'_>,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0usize;
    for (bank_id, kind, id) in &erasure.entities {
        purged += tx
            .execute(
                "UPDATE sync_mutations SET content_sealed = $4, encrypted = 0
                 WHERE bank_id = $1 AND entity_kind = $2 AND entity_id = $3",
                &[bank_id, kind, id, &ERASED_SYNC_PAYLOAD],
            )
            .am("erase sync journal")?
            .try_into()
            .unwrap_or(0usize);
    }
    let rows = tx
        .query(
            "SELECT sync_mutation_id, bank_id, envelope_json FROM sync_dead_letter",
            &[],
        )
        .am("erase dead letter query")?;
    for row in &rows {
        let (mutation_id, bank_id, envelope): (String, String, String) =
            (row.get(0), row.get(1), row.get(2));
        if erasure.names_envelope(&bank_id, &envelope) {
            purged += tx
                .execute(
                    "UPDATE sync_dead_letter SET envelope_json = $2 WHERE sync_mutation_id = $1",
                    &[&mutation_id, &ERASED_SYNC_PAYLOAD],
                )
                .am("erase dead letter blank")?
                .try_into()
                .unwrap_or(0usize);
        }
    }
    Ok(purged)
}

#[cfg(test)]
#[path = "postgres_triple_purge_tests.rs"]
mod postgres_triple_purge_tests;
