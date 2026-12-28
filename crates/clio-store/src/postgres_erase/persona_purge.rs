// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres erasure transaction's purge SQL
//! for the content of a bank that names no subject.
//!
//! ## Owns
//! - The Postgres purge of the persona content of a bank, including its
//!   sync-derived copies (journal payload, dead-letter envelope), and of the
//!   values of its continuous attributes
//! - The presence check for that content
//! - The Postgres `persona-erase` advisory lock and the bank-level
//!   `persona_erase_tombstones` write that fail-closes later persona writes
//!   into an erased bank
//!
//! ## Does not own
//! - The erasure transaction orchestration and tombstone writes (`postgres_erase`)
//! - SQLite parity (see `sqlite_erase_purge`)
//! - Persona write/read SQL (`postgres_persona`)
//!
//! ## Boundary
//!
//! Changes to which bank-scoped rows the erasure purges should normally require
//! changes here and in `compliance_store`. Persona repository changes should
//! not require changes here.
//!
//! Keep this module focused on the Postgres erasure SQL of bank-scoped content.

use crate::copy_owner::{BLANK_DEAD_LETTER, BLANK_JOURNAL, EMPTY_PERSONA_JOURNAL, PERSONA_JOURNAL};
use crate::erase_notes::{
    BLANK_PERSONA_CONFLICTS, CONTINUOUS_TABLES, OBSERVATION_ROWS, holds_bank_values, holds_value,
    name_trigger_remedy,
};
use crate::migrate::IntoAmError;
use clio_types::AmError;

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
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<bool, AmError> {
    let stored: bool = tx
        .query_one(&holds_bank_values(), &[&bank_id])
        .am("erase bank values probe")?
        .get(0);
    Ok(stored || dead_letter_has_persona(tx, bank_id)?)
}

/// Whether any of the bank's quarantined dead-letter envelopes carries a
/// persona mutation. The table has no `entity_kind` column, so the match is
/// the same Rust-side envelope parse the purge uses.
fn dead_letter_has_persona(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<bool, AmError> {
    Ok(tx
        .query(
            "SELECT envelope_json FROM sync_dead_letter WHERE bank_id = $1",
            &[&bank_id],
        )
        .am("erase persona dead letter count")?
        .iter()
        .any(|r| envelope_entity_kind(&r.get::<_, String>(0)).as_deref() == Some("persona")))
}

/// Serialize one bank's persona erasure against persona write transactions:
/// the erase and every persona write for the bank take this transaction-scoped
/// advisory lock first (keyed `persona-erase:<bank>`), so an in-flight persona
/// write commits before the erase purges and tombstones the bank, and a write
/// that starts after the erase observes the tombstone and refuses.
pub(crate) fn lock_persona_erase(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<(), AmError> {
    tx.execute(
        "SELECT pg_advisory_xact_lock(hashtext('persona-erase:' || $1))",
        &[&bank_id],
    )
    .am("persona erase advisory lock")?;
    Ok(())
}

/// Record the bank-level persona erasure tombstone. Persona rows carry no
/// subject attribution, so the purge is bank-scoped; this tombstone is what
/// fail-closes later persona writes into the erased bank (the persona write
/// transactions probe it under the same advisory lock and refuse with
/// `ErasedSubject`).
pub(crate) fn write_persona_erase_tombstone(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    erased_at: &str,
) -> Result<(), AmError> {
    tx.execute(
        "INSERT INTO persona_erase_tombstones (bank_id, erased_at)
         VALUES ($1, $2)
         ON CONFLICT (bank_id) DO UPDATE SET erased_at = EXCLUDED.erased_at",
        &[&bank_id, &erased_at],
    )
    .am("persona erase tombstone write")?;
    Ok(())
}

/// The `entity_kind` recorded inside a dead-letter envelope's mutation JSON.
fn envelope_entity_kind(envelope_json: &str) -> Option<String> {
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
///   `item_subject_id`, which reads only a top-level `subject_id` and defaults
///   to the literal `sync-journal` for persona payloads — a DEK erasure never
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
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<usize, AmError> {
    let purged = tx
        .execute(
            &format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND {PERSONA_JOURNAL}"),
            &[&bank_id],
        )
        .am("erase sync journal persona")?;
    tx.execute(
        &format!("{BLANK_JOURNAL} WHERE bank_id = $1 AND {EMPTY_PERSONA_JOURNAL}"),
        &[&bank_id],
    )
    .am("erase sync journal persona key")?;
    let mut purged: usize = purged.try_into().unwrap_or(0usize);
    // The dead-letter table stores the whole mutation envelope and has no
    // `entity_kind` column, so match the persona rows in Rust.
    let ids: Vec<String> = tx
        .query(
            "SELECT sync_mutation_id, envelope_json FROM sync_dead_letter
             WHERE bank_id = $1",
            &[&bank_id],
        )
        .am("erase sync dead letter query")?
        .iter()
        .filter(|r| envelope_entity_kind(&r.get::<_, String>(1)).as_deref() == Some("persona"))
        .map(|r| r.get::<_, String>(0))
        .collect();
    for id in ids {
        purged += tx
            .execute(
                &format!("{BLANK_DEAD_LETTER} WHERE bank_id = $1 AND sync_mutation_id = $2"),
                &[&bank_id, &id],
            )
            .am("erase sync dead letter blank")?
            .try_into()
            .unwrap_or(0usize);
    }
    // Not counted: a conflict holds the key alone, no context.
    tx.execute(BLANK_PERSONA_CONFLICTS, &[&bank_id])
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
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<usize, AmError> {
    let mut purged = tx
        .execute(
            "DELETE FROM persona_stable_entries WHERE bank_id = $1",
            &[&bank_id],
        )
        .am("erase persona stable entries")?
        .try_into()
        .unwrap_or(0usize);
    purged += tx
        .execute(
            "DELETE FROM persona_preferences WHERE bank_id = $1",
            &[&bank_id],
        )
        .am("erase persona preferences")?
        .try_into()
        .unwrap_or(0usize);
    purged += purge_sync_persona_copies(tx, bank_id)?;
    Ok(purged)
}

/// Delete the values of the bank's continuous attributes, which are bank-scoped
/// too, and take them out of the audit rows of the observations. The attribute
/// stays declared, so the bank accepts new observations.
pub(crate) fn purge_continuous_values(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
) -> Result<(), AmError> {
    for table in CONTINUOUS_TABLES {
        tx.execute(
            &format!("DELETE FROM {table} WHERE bank_id = $1"),
            &[&bank_id],
        )
        .am("erase continuous values")?;
    }
    let rows = tx
        .query(OBSERVATION_ROWS, &[&bank_id])
        .am("erase observation rows query")?;
    for row in &rows {
        let (id, detail): (&str, &str) = (row.get(0), row.get(1));
        if holds_value(detail) {
            tx.execute(
                "UPDATE audit_events SET detail_json =
                   audit_detail_without_values(audit_detail_without_notes(detail_json))
                 WHERE id = $1",
                &[&id],
            )
            .am("erase observation rows update")
            .map_err(name_trigger_remedy)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "postgres_persona_purge_tests.rs"]
mod postgres_persona_purge_tests;

#[cfg(test)]
#[path = "persona_purge_values_tests.rs"]
mod persona_purge_values_tests;
