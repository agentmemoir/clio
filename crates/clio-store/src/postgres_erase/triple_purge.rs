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
//! - Dropping the entity id from the stored push watermarks
//! - The read that says whether a record carries a task id (`task_carried`)
//! - Reading copies and watermarks only in the banks the erasure covers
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
use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL, CopyOwner, HOLDS_MARK, lookup_mark};
use crate::dek::DekProvider;
use crate::erase_sync_copies::{
    CARRIED_TASK, CopyBanks, SyncErasure, UNKNOWN_JOURNAL, owner_unknown,
};
use crate::migrate::IntoAmError;
use crate::push_watermark::without_entity;
use clio_types::AmError;
use postgres::GenericClient;
use std::collections::BTreeSet;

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

/// The erasure of `subject_id` before it destroyed a record. See
/// `crate::sqlite_erase_triples::sync_erasure`.
pub(crate) fn sync_erasure(
    client: &mut impl GenericClient,
    kms: &dyn DekProvider,
    subject_id: &str,
) -> Result<SyncErasure, AmError> {
    let holds_mark = || {
        let row = client.query_one(HOLDS_MARK, &[]).am("stored mark read")?;
        Ok(row.get(0))
    };
    Ok(SyncErasure {
        text_mark: lookup_mark(kms, subject_id, holds_mark)?,
        ..SyncErasure::new(subject_id)
    })
}

/// The banks among `banks` with a sync copy that is the subject's. See
/// `crate::sqlite_erase_triples::owned_copy_banks`.
pub(crate) fn owned_copy_banks(
    client: &mut impl GenericClient,
    kms: &dyn DekProvider,
    banks: &CopyBanks,
    subject_id: &str,
) -> Result<BTreeSet<String>, AmError> {
    let erasure = sync_erasure(client, kms, subject_id)?;
    let owned_by = erasure.owner_match();
    let mut held = owned_journal_rows(client, banks)?;
    // An owner that does not parse leaves the copy of anyone, so it is erasable
    // content for this subject as much as one the owner names.
    held.retain(|row| {
        CopyOwner::decode(row.get(2)).is_none_or(|owner| owned_by(row.get(1), &owner))
    });
    let mut quarantined = dead_letters(client, banks)?;
    quarantined.retain(|row| {
        erasure.names_envelope(row.get(1), row.get(2))
            || CopyOwner::unreadable(row.get(3))
            || CopyOwner::decode(row.get(3)).is_some_and(|owner| owned_by(row.get(1), &owner))
    });
    Ok(held
        .iter()
        .chain(&quarantined)
        .map(|row| row.get(1))
        .collect())
}

/// Mutation id, bank, and owner of every journal row of `banks` that records an
/// owner.
fn owned_journal_rows(
    tx: &mut impl GenericClient,
    banks: &CopyBanks,
) -> Result<Vec<postgres::Row>, AmError> {
    let mut rows = tx
        .query(
            "SELECT sync_mutation_id, bank_id, copy_owner FROM sync_mutations
             WHERE copy_owner IS NOT NULL",
            &[],
        )
        .am("erase owned journal query")?;
    rows.retain(|row| banks.covers(row.get(1)));
    Ok(rows)
}

/// Mutation id, bank, envelope, and recorded owner of every dead letter of
/// `banks`.
fn dead_letters(
    tx: &mut impl GenericClient,
    banks: &CopyBanks,
) -> Result<Vec<postgres::Row>, AmError> {
    let mut rows = tx
        .query(
            "SELECT sync_mutation_id, bank_id, envelope_json, copy_owner FROM sync_dead_letter",
            &[],
        )
        .am("erase dead letter query")?;
    rows.retain(|row| banks.covers(row.get(1)));
    Ok(rows)
}

/// Whether a record of the bank carries the task id, as of this statement. See
/// [`CARRIED_TASK`].
pub(crate) fn task_carried(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    task_id: &str,
) -> Result<bool, AmError> {
    let row = tx
        .query_opt(CARRIED_TASK, &[&bank_id, &task_id])
        .am("erase task record read")?;
    Ok(row.is_some())
}

/// Blank the sync-derived copies of every record an erasure destroyed.
///
/// See `crate::sqlite_erase_triples::purge_sync_copies` for why each copy
/// outlives the subject DEK, which copies are the subject's, and what becomes
/// of a copy whose owner is unknown. Both rows keep their bookkeeping columns
/// so sync's own replay and ack accounting stay sane, and the push watermarks
/// lose the entity id they name. Returns the number of journal and dead-letter
/// rows blanked.
pub(crate) fn purge_sync_copies(
    tx: &mut postgres::Transaction<'_>,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0u64;
    let mut banks: BTreeSet<String> = BTreeSet::new();
    for (bank_id, kind, id) in &erasure.entities {
        banks.insert(bank_id.clone());
        purged += tx
            .execute(
                &format!(
                    "{BLANK_JOURNAL} WHERE bank_id = $1 AND entity_kind = $2 AND entity_id = $3"
                ),
                &[bank_id, kind, id],
            )
            .am("erase sync journal")?;
    }
    // A record can take a task id at any time, so the statement that blanks asks.
    for (bank_id, task_id) in &erasure.tasks {
        purged += tx
            .execute(
                &format!(
                    "{BLANK_JOURNAL} WHERE bank_id = $1 AND entity_kind = 'task'
                       AND entity_id = $2 AND NOT EXISTS ({CARRIED_TASK})"
                ),
                &[bank_id, task_id],
            )
            .am("erase task sync journal")?;
    }
    let owned_by = erasure.owner_match();
    let mut unreadable = Vec::new();
    for row in owned_journal_rows(tx, &erasure.banks)? {
        let (mutation_id, bank_id): (String, String) = (row.get(0), row.get(1));
        if CopyOwner::unreadable(row.get(2)) {
            unreadable.push((mutation_id, bank_id));
        } else if CopyOwner::decode(row.get(2)).is_some_and(|owner| owned_by(&bank_id, &owner)) {
            purged += tx
                .execute(
                    &format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND sync_mutation_id = $2"),
                    &[&bank_id, &mutation_id],
                )
                .am("erase owned sync journal")?;
            banks.insert(bank_id);
        }
    }
    let letters = dead_letters(tx, &erasure.banks)?;
    // Asked after the letters are read: a record committed with one is then seen.
    let now = erasure.with_free_tasks(|bank_id, task_id| task_carried(tx, bank_id, task_id))?;
    for row in letters {
        let (mutation_id, bank_id, envelope): (String, String, String) =
            (row.get(0), row.get(1), row.get(2));
        let owner = CopyOwner::decode(row.get(3));
        let named = now.names_envelope(&bank_id, &envelope)
            || owner
                .as_ref()
                .is_some_and(|owner| owned_by(&bank_id, owner));
        if named || CopyOwner::unreadable(row.get(3)) || owner_unknown(owner.as_ref(), &envelope) {
            purged += tx
                .execute(
                    &format!("{BLANK_DEAD_LETTER} WHERE bank_id = $1 AND sync_mutation_id = $2"),
                    &[&bank_id, &mutation_id],
                )
                .am("erase dead letter blank")?;
        }
        if named {
            banks.insert(bank_id);
        }
    }
    for bank_id in &banks {
        purged += tx
            .execute(
                &format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND {UNKNOWN_JOURNAL}"),
                &[bank_id],
            )
            .am("erase unknown sync journal")?;
    }
    for (mutation_id, bank_id) in unreadable {
        if banks.contains(&bank_id) {
            purged += tx
                .execute(
                    &format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND sync_mutation_id = $2"),
                    &[&bank_id, &mutation_id],
                )
                .am("erase unreadable owner journal")?;
        }
    }
    purge_push_watermarks(tx, &erasure.banks)?;
    Ok(usize::try_from(purged).unwrap_or(usize::MAX))
}

/// Drop the entity id from every stored push watermark of `banks`. See
/// `crate::sqlite_erase_triples` for why no id is matched. The rows are locked
/// in one order, so a push that advances a cursor meanwhile keeps its advance
/// and two erasures cannot deadlock here.
pub(crate) fn purge_push_watermarks(
    tx: &mut postgres::Transaction<'_>,
    banks: &CopyBanks,
) -> Result<(), AmError> {
    let cursors = tx
        .query(
            "SELECT bank_id, peer_id, cursor_token FROM sync_cursors
             ORDER BY bank_id, peer_id FOR UPDATE",
            &[],
        )
        .am("erase watermarks query")?;
    for row in cursors {
        let (bank_id, label, token): (String, String, String) =
            (row.get(0), row.get(1), row.get(2));
        if banks.covers(&bank_id)
            && let Some(stripped) = without_entity(&bank_id, &token)
        {
            tx.execute(
                "UPDATE sync_cursors SET cursor_token = $3 WHERE bank_id = $1 AND peer_id = $2",
                &[&bank_id, &label, &stripped],
            )
            .am("erase watermark")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "postgres_triple_purge_tests.rs"]
mod postgres_triple_purge_tests;
