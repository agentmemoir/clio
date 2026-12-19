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
use crate::erase_sync_copies::SyncErasure;
use crate::migrate::IntoAmError;
use clio_types::AmError;

/// Content-free replacement written over a purged sync payload, matching the
/// marker the persona purge uses for the same reason.
const ERASED_SYNC_ENVELOPE: &str = r#"{"erased":true}"#;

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

/// Blank the sync-derived copies of every record one bank's erasure destroyed.
///
/// See `crate::sqlite_erase_triples::purge_sync_copies` for why each copy
/// outlives the subject DEK. Both rows keep their bookkeeping columns so sync's
/// own replay and ack accounting stay sane; only the payload is replaced with a
/// content-free marker. Returns the number of journal and dead-letter rows
/// blanked.
pub(crate) fn purge_sync_copies(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0usize;
    for (kind, id) in &erasure.entities {
        purged += tx
            .execute(
                "UPDATE sync_mutations SET content_sealed = NULL, encrypted = 0
                 WHERE bank_id = $1 AND entity_kind = $2 AND entity_id = $3",
                &[&bank_id, kind, id],
            )
            .am("erase sync journal")?
            .try_into()
            .unwrap_or(0usize);
    }
    purged += purge_dead_letter_copies(tx, bank_id, erasure)?;
    Ok(purged)
}

/// Blank the dead-letter envelopes that hold erased content.
///
/// `sync_dead_letter` has no `entity_kind` or `entity_id` column, so the match is
/// a Rust-side envelope parse. Returns the number of envelopes blanked.
fn purge_dead_letter_copies(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let rows = tx
        .query(
            "SELECT sync_mutation_id, envelope_json FROM sync_dead_letter WHERE bank_id = $1",
            &[&bank_id],
        )
        .am("erase dead letter query")?;
    let mut purged = 0usize;
    for row in &rows {
        let mutation_id: String = row.get(0);
        let envelope: String = row.get(1);
        if erasure.names_envelope(&envelope) {
            purged += tx
                .execute(
                    "UPDATE sync_dead_letter SET envelope_json = $2 WHERE sync_mutation_id = $1",
                    &[&mutation_id, &ERASED_SYNC_ENVELOPE],
                )
                .am("erase dead letter blank")?
                .try_into()
                .unwrap_or(0usize);
        }
    }
    Ok(purged)
}
