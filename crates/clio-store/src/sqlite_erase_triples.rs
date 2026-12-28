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
//! - Dropping the entity id from the stored push watermarks
//! - The read that says whether a record carries a task id (`task_carried`)
//! - Reading copies and watermarks only in the banks the erasure covers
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
use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL, CopyOwner, HOLDS_MARK, lookup_mark};
use crate::dek::DekProvider;
use crate::erase_sync_copies::{
    CARRIED_TASK, CopyBanks, SyncErasure, UNKNOWN_JOURNAL, owner_unknown,
};
use crate::migrate::IntoAmError;
use crate::push_watermark::without_entity;
use clio_types::AmError;
use rusqlite::params;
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
/// that. So a copy is blanked here when it names an erased record, when its
/// recorded owner is the erased subject or one of the erased items, and, for a
/// dead letter, when its plaintext content is the subject's (see
/// [`SyncErasure`]). A copy in a bank the erasure does not cover stays: that
/// bank seals the subject under a live key of its own.
///
/// A copy whose owner is unknown, or recorded in a form that does not parse, is
/// blanked too: a dead letter by every
/// erasure that covers its bank, a journal row by one that destroyed a record or
/// blanked a copy in the same bank. Such a copy is erasable content as well, so
/// the bank that keeps it alone is a bank the erasure reaches, and the erasure
/// runs there instead of answering as for an unknown subject.
///
/// Both rows keep their bookkeeping columns so sync's own replay and ack
/// accounting stay sane; only what can hold content is replaced (see
/// [`BLANK_JOURNAL`] and [`BLANK_DEAD_LETTER`]). The push watermarks lose the
/// entity id they name. Returns the number of journal and dead-letter rows
/// blanked.
pub(crate) fn purge_sync_copies(
    tx: &rusqlite::Transaction<'_>,
    erasure: &SyncErasure,
) -> Result<usize, AmError> {
    let mut purged = 0usize;
    let mut banks: BTreeSet<String> = BTreeSet::new();
    for (bank_id, kind, id) in &erasure.entities {
        banks.insert(bank_id.clone());
        purged += tx
            .execute(
                &format!(
                    "{BLANK_JOURNAL} WHERE bank_id = ?1 AND entity_kind = ?2 AND entity_id = ?3"
                ),
                params![bank_id, kind, id],
            )
            .am("erase sync journal")?;
    }
    for (bank_id, task_id) in &erasure.tasks {
        purged += tx
            .execute(
                &format!(
                    "{BLANK_JOURNAL} WHERE bank_id = $1 AND entity_kind = 'task'
                       AND entity_id = $2 AND NOT EXISTS ({CARRIED_TASK})"
                ),
                params![bank_id, task_id],
            )
            .am("erase task sync journal")?;
    }
    let owned_by = erasure.owner_match();
    let mut unreadable = Vec::new();
    for (mutation_id, bank_id, owner) in owned_journal_rows(tx, &erasure.banks)? {
        let Some(owner) = owner else {
            unreadable.push((mutation_id, bank_id));
            continue;
        };
        if owned_by(&bank_id, &owner) {
            purged += tx
                .execute(
                    &format!("{BLANK_JOURNAL} WHERE bank_id = ?1 AND sync_mutation_id = ?2"),
                    params![bank_id, mutation_id],
                )
                .am("erase owned sync journal")?;
            banks.insert(bank_id);
        }
    }
    let letters = dead_letters(tx, &erasure.banks)?;
    let now = erasure.with_free_tasks(|bank_id, task_id| task_carried(tx, bank_id, task_id))?;
    for (mutation_id, bank_id, envelope, owner) in letters {
        let unreadable = CopyOwner::unreadable(owner.as_deref());
        let owner = CopyOwner::decode(owner.as_deref());
        let named = now.names_envelope(&bank_id, &envelope)
            || owner
                .as_ref()
                .is_some_and(|owner| owned_by(&bank_id, owner));
        if named || unreadable || owner_unknown(owner.as_ref(), &envelope) {
            purged += tx
                .execute(
                    &format!("{BLANK_DEAD_LETTER} WHERE bank_id = ?1 AND sync_mutation_id = ?2"),
                    params![bank_id, mutation_id],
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
                &format!("{BLANK_JOURNAL} WHERE bank_id = ?1 AND {UNKNOWN_JOURNAL}"),
                params![bank_id],
            )
            .am("erase unknown sync journal")?;
    }
    for (mutation_id, bank_id) in unreadable {
        if banks.contains(&bank_id) {
            purged += tx
                .execute(
                    &format!("{BLANK_JOURNAL} WHERE bank_id = ?1 AND sync_mutation_id = ?2"),
                    params![bank_id, mutation_id],
                )
                .am("erase unreadable owner journal")?;
        }
    }
    purge_push_watermarks(tx, &erasure.banks)?;
    Ok(purged)
}

/// Whether a record of the bank carries the task id. See [`CARRIED_TASK`].
pub(crate) fn task_carried(
    conn: &rusqlite::Connection,
    bank_id: &str,
    task_id: &str,
) -> Result<bool, AmError> {
    conn.prepare_cached(CARRIED_TASK)
        .and_then(|mut records| records.exists([bank_id, task_id]))
        .am("erase task record read")
}

/// Drop the entity id from every stored push watermark of `banks`.
///
/// A watermark names the last row a push sent, and an edge id or a persona key
/// can hold caller text. The named row can be long gone, so no id is matched:
/// each watermark keeps its stamp alone, and the next push sends the rows of
/// that stamp again.
pub(crate) fn purge_push_watermarks(
    tx: &rusqlite::Transaction<'_>,
    banks: &CopyBanks,
) -> Result<(), AmError> {
    let cursors = {
        let mut stmt = tx
            .prepare("SELECT bank_id, peer_id, cursor_token FROM sync_cursors")
            .am("erase watermarks prepare")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .am("erase watermarks query")?
            .collect::<Result<Vec<(String, String, String)>, _>>()
            .am("erase watermarks rows")?
    };
    for (bank_id, label, token) in cursors {
        if banks.covers(&bank_id)
            && let Some(stripped) = without_entity(&bank_id, &token)
        {
            tx.execute(
                "UPDATE sync_cursors SET cursor_token = ?3 WHERE bank_id = ?1 AND peer_id = ?2",
                params![bank_id, label, stripped],
            )
            .am("erase watermark")?;
        }
    }
    Ok(())
}

/// The erasure of `subject_id` before it destroyed a record, with the mark of the
/// copies that hold the subject as a text name.
///
/// # Errors
/// Storage failures, or a key store that lost the key of a stored mark.
pub(crate) fn sync_erasure(
    conn: &rusqlite::Connection,
    kms: &dyn DekProvider,
    subject_id: &str,
) -> Result<SyncErasure, AmError> {
    let holds_mark = || {
        conn.query_row(HOLDS_MARK, [], |row| row.get(0))
            .am("stored mark read")
    };
    Ok(SyncErasure {
        text_mark: lookup_mark(kms, subject_id, holds_mark)?,
        ..SyncErasure::new(subject_id)
    })
}

/// The banks among `banks` with a sync copy that is the subject's: a dead letter
/// whose plaintext content the subject owns, or a copy whose recorded owner is
/// the subject. Such a copy is erasable content even when the subject has no
/// other row there: a refused peer write leaves only the quarantined envelope,
/// and a server that relays a change it could not apply leaves only the journal
/// row.
pub(crate) fn owned_copy_banks(
    conn: &rusqlite::Connection,
    kms: &dyn DekProvider,
    banks: &CopyBanks,
    subject_id: &str,
) -> Result<BTreeSet<String>, AmError> {
    let erasure = sync_erasure(conn, kms, subject_id)?;
    let owned_by = erasure.owner_match();
    let journal = owned_journal_rows(conn, banks)?
        .into_iter()
        // An owner that does not parse leaves the copy of anyone, so it is
        // erasable content for this subject as much as one the owner names.
        .filter(|(_, bank_id, owner)| owner.as_ref().is_none_or(|owner| owned_by(bank_id, owner)))
        .map(|(_, bank_id, _)| bank_id);
    let quarantined = dead_letters(conn, banks)?
        .into_iter()
        .filter(|(_, bank_id, envelope, owner)| {
            erasure.names_envelope(bank_id, envelope)
                || CopyOwner::unreadable(owner.as_deref())
                || CopyOwner::decode(owner.as_deref())
                    .is_some_and(|owner| owned_by(bank_id, &owner))
        })
        .map(|(_, bank_id, ..)| bank_id);
    Ok(journal.chain(quarantined).collect())
}

/// Mutation id, bank, and owner of every journal row of `banks` that records an
/// owner. `None` is an owner that does not parse.
fn owned_journal_rows(
    tx: &rusqlite::Connection,
    banks: &CopyBanks,
) -> Result<Vec<(String, String, Option<CopyOwner>)>, AmError> {
    let mut stmt = tx
        .prepare(
            "SELECT sync_mutation_id, bank_id, copy_owner FROM sync_mutations
             WHERE copy_owner IS NOT NULL",
        )
        .am("erase owned journal prepare")?;
    let mut rows = stmt.query([]).am("erase owned journal query")?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().am("erase owned journal row")? {
        let bank_id: String = row.get(1).am("erase owned journal bank")?;
        let owner: String = row.get(2).am("erase owned journal owner")?;
        if banks.covers(&bank_id) {
            let owner = CopyOwner::decode(Some(&owner));
            found.push((row.get(0).am("erase owned journal id")?, bank_id, owner));
        }
    }
    Ok(found)
}

/// Mutation id, bank, envelope, and recorded owner of every dead letter of
/// `banks`. A quarantined copy can sit in a bank that holds no live row of the
/// subject (a refused mutation never wrote one), so every covered bank is read.
/// `sync_dead_letter` has no `entity_kind` or `entity_id` column, so the match
/// is a Rust-side envelope parse.
#[expect(clippy::type_complexity, reason = "one private row shape, two readers")]
fn dead_letters(
    tx: &rusqlite::Connection,
    banks: &CopyBanks,
) -> Result<Vec<(String, String, String, Option<String>)>, AmError> {
    let mut stmt = tx
        .prepare(
            "SELECT sync_mutation_id, bank_id, envelope_json, copy_owner FROM sync_dead_letter",
        )
        .am("erase dead letter prepare")?;
    let mut rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .am("erase dead letter query")?
        .collect::<Result<Vec<(_, String, _, _)>, _>>()
        .am("erase dead letter rows")?;
    rows.retain(|(_, bank_id, ..)| banks.covers(bank_id));
    Ok(rows)
}

#[cfg(test)]
#[path = "sqlite_erase_triples_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sqlite_erase_triples_seal_erase_tests.rs"]
pub(crate) mod sqlite_erase_triples_seal_erase_tests;
