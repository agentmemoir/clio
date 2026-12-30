// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the transaction-scoped belief create/append
//! bodies shared by both backends: belief identity insert (with sealed optional
//! context), confidence-trajectory inserts, `updated_at` sync, and the belief
//! audit row with hash-only context telemetry.
//!
//! ## Owns
//! - `create_belief_*_tx` / `append_confidence_*_tx` SQL for SQLite and Postgres
//! - Sealed-context persistence, the `context_as_of` stamp, the
//!   monotonic `updated_at` sync, and context-telemetry merge inside those txs
//! - The shared `validate_belief_create` / `validate_append` validators the
//!   per-backend impls and batch executors call before their transactions
//!
//! ## Does not own
//! - The `BeliefStore` contract or validation (`belief_store`)
//! - The trajectory-row INSERT bodies (`belief_entry_insert`)
//! - Sealing/opening ciphertext (callers seal before calling)
//!
//! ## Boundary
//!
//! Changes to belief-row SQL should normally require changes here. Changes to
//! the belief repository surface should require `belief_store`.
//!
//! Keep this module focused on belief write transaction bodies.

use crate::belief_store::belief_context_order::{context_corrected_at, context_stamp};
use crate::belief_store::{
    belief_audit_detail, belief_context_stats, map_belief_insert, require_nonempty, unique_entry_id,
};
use crate::migrate::{IntoAmError, now_iso};
use crate::postgres_subject_slot::{
    locked_row_tx, record_subject_key_postgres, subject_is_shredded_postgres_tx,
};
use crate::send_queue::later_second;
use crate::subject_slot::{record_subject_key_sqlite, subject_is_shredded_sqlite};
use clio_types::{AmError, BeliefObject, ConfidenceEntry, ErrorCode};
use postgres::Transaction as PgTransaction;

/// Validate the belief identity, trajectory, and optional context shared by
/// both backends.
///
/// Callers use this before opening their transaction so both backends reject
/// the same malformed input with the same error.
pub(crate) fn validate_belief_create(belief: &BeliefObject, actor: &str) -> Result<(), AmError> {
    belief.validate()?;
    crate::item_persist::require_actor(actor)?;
    if belief.confidence_history.is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "belief create requires at least one confidence entry",
        ));
    }
    Ok(())
}

/// Validate an append request shared by both backends.
pub(crate) fn validate_append(
    bank_id: &str,
    entry: &ConfidenceEntry,
    actor: &str,
) -> Result<(), AmError> {
    entry.validate()?;
    crate::item_persist::require_actor(actor)?;
    require_nonempty(bank_id, "bank_id")?;
    Ok(())
}

/// When the context of a new belief took effect, and the change stamp of its
/// row. A restore or sync states the time of a correction, which moves the change
/// stamp as the correction did; any other context has the creation time.
fn create_stamps(belief: &BeliefObject) -> (String, String) {
    let newest = newest_entry(belief).as_of.clone();
    let stated = belief.context.as_ref().and(belief.context_as_of.as_deref());
    let corrected = context_corrected_at(stated, &belief.created_at);
    let effective = context_stamp(corrected, &belief.created_at);
    let changed = corrected.map_or(newest.clone(), |_| newest.max(effective.clone()));
    (effective, changed)
}

/// Create a belief row + initial trajectory + audit on SQLite.
pub(crate) fn create_belief_sqlite_tx(
    tx: &rusqlite::Transaction<'_>,
    belief: &BeliefObject,
    cipher: &str,
    context_cipher: Option<&str>,
    dek_ref: &str,
    key: &str,
    actor: &str,
) -> Result<(), AmError> {
    use rusqlite::params;
    let ts = now_iso();
    let audit_id = format!("audit-{}-{ts}", belief.id);
    let entries: Vec<(String, ConfidenceEntry)> = belief
        .confidence_history
        .iter()
        .map(|e| (unique_entry_id(&belief.id, &e.as_of), e.clone()))
        .collect();
    let (context_time, updated_at) = create_stamps(belief);
    let last_entry = newest_entry(belief);
    let context_as_of = context_cipher.map(|_| context_time.as_str());
    let context_stats = belief_context_stats(belief.context.as_deref());
    let audit_detail = belief_audit_detail(
        "created",
        last_entry.confidence,
        last_entry.source_type.as_str(),
        belief.confidence_history.len(),
        Some(&context_stats),
    );
    record_subject_key_sqlite(tx, &belief.bank_id, &belief.subject_id, dek_ref, &ts)?;
    map_belief_insert(
        tx.execute(
            "INSERT INTO beliefs (
                id, bank_id, subject_id, proposition_key, proposition_ciphertext,
                context_cipher, context_as_of, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                belief.id,
                belief.bank_id,
                belief.subject_id,
                key,
                cipher,
                context_cipher,
                context_as_of,
                belief.created_at,
                updated_at,
            ],
        )
        .map(|n| n as u64)
        .map_err(|e| e.to_string()),
    )?;
    for (entry_id, entry) in &entries {
        insert_entry_sqlite(tx, entry_id, &belief.id, entry, &ts)?;
    }
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, epistemic_kind, confidence,
            actor, detail_json, created_at
         ) VALUES (?1, ?2, 'belief_observe', ?3, 'belief', ?4, ?5, ?6, ?7)",
        params![
            audit_id,
            belief.bank_id,
            belief.id,
            last_entry.confidence,
            actor,
            audit_detail,
            ts,
        ],
    )
    .am("belief audit insert")?;
    crate::send_queue_sqlite::queue_if_passed(tx, &belief.bank_id, "belief", &belief.id, actor)
}

/// Append one confidence entry + `updated_at` sync + audit on SQLite.
///
/// `context_cipher` / `context_stats` are `None` when the caller omitted a
/// context: the stored context is preserved and no context telemetry is added.
pub(crate) fn append_confidence_sqlite_tx(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    belief_id: &str,
    entry: &ConfidenceEntry,
    actor: &str,
    context_cipher: Option<&str>,
    context_stats: Option<&serde_json::Value>,
) -> Result<(), AmError> {
    use rusqlite::{OptionalExtension, params};
    let ts = now_iso();
    let entry_id = unique_entry_id(belief_id, &entry.as_of);
    let audit_id = format!("audit-{belief_id}-{entry_id}");
    let current: Option<(String, String)> = tx
        .query_row(
            "SELECT subject_id, COALESCE(updated_at, created_at) FROM beliefs
             WHERE id = ?1 AND bank_id = ?2",
            params![belief_id, bank_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .am("belief exists")?;
    let Some((subject, stamp)) = current else {
        return Err(belief_not_found(belief_id));
    };
    if subject_is_shredded_sqlite(tx, bank_id, &subject)? {
        return Err(crate::item_persist::shredded_subject_err());
    }
    if let Some(cipher) = context_cipher {
        tx.execute(
            "UPDATE beliefs SET context_cipher = ?1 WHERE id = ?2 AND bank_id = ?3",
            params![cipher, belief_id, bank_id],
        )
        .am("belief context replace")?;
    }
    insert_entry_sqlite(tx, &entry_id, belief_id, entry, &ts)?;
    // MAX keeps the change stamp monotonic: an entry whose `as_of` is older
    // than the current stamp (for example a late-arriving observation after a
    // correction) must never move `updated_at` backwards, or the change feed
    // (`COALESCE(updated_at, created_at) > watermark`) stops selecting the row.
    tx.execute(
        "UPDATE beliefs
         SET updated_at = MAX(COALESCE(updated_at, created_at),
                              (SELECT MAX(as_of) FROM belief_confidence_entries
                               WHERE belief_id = ?1))
         WHERE id = ?1 AND bank_id = ?2",
        params![belief_id, bank_id],
    )
    .am("belief updated_at sync")?;
    let entry_count: usize = tx
        .query_row(
            "SELECT COUNT(*) FROM belief_confidence_entries WHERE belief_id = ?1",
            params![belief_id],
            |r| r.get(0),
        )
        .am("belief entry count")?;
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, epistemic_kind, confidence,
            actor, detail_json, created_at
         ) VALUES (?1, ?2, 'belief_observe', ?3, 'belief', ?4, ?5, ?6, ?7)",
        params![
            audit_id,
            bank_id,
            belief_id,
            entry.confidence,
            actor,
            belief_audit_detail(
                "appended",
                entry.confidence,
                entry.source_type.as_str(),
                entry_count,
                context_stats,
            ),
            ts,
        ],
    )
    .am("belief audit append")?;
    // A sync record names a version by its whole second.
    let queue = if later_second(&entry.as_of, &stamp) {
        crate::send_queue_sqlite::queue_if_passed
    } else {
        crate::send_queue_sqlite::queue_unmoved
    };
    queue(tx, bank_id, "belief", belief_id, actor)
}

/// Create a belief row + initial trajectory + audit on Postgres.
pub(crate) fn create_belief_postgres_tx(
    tx: &mut PgTransaction<'_>,
    belief: &BeliefObject,
    cipher: &str,
    context_cipher: Option<&str>,
    dek_ref: &str,
    key: &str,
    actor: &str,
) -> Result<(), AmError> {
    crate::postgres_memory::lock_subject_write_tx(tx, &belief.subject_id)?;
    let ts = now_iso();
    let audit_id = format!("audit-{}-{ts}", belief.id);
    let entries: Vec<(String, ConfidenceEntry)> = belief
        .confidence_history
        .iter()
        .map(|e| (unique_entry_id(&belief.id, &e.as_of), e.clone()))
        .collect();
    let (context_time, updated_at) = create_stamps(belief);
    let last_entry = newest_entry(belief);
    let context_as_of = context_cipher.map(|_| context_time.as_str());
    let context_stats = belief_context_stats(belief.context.as_deref());
    let audit_detail = belief_audit_detail(
        "created",
        last_entry.confidence,
        last_entry.source_type.as_str(),
        belief.confidence_history.len(),
        Some(&context_stats),
    );
    record_subject_key_postgres(tx, &belief.bank_id, &belief.subject_id, dek_ref, &ts)?;
    map_belief_insert(
        tx.execute(
            "INSERT INTO beliefs (
                id, bank_id, subject_id, proposition_key, proposition_ciphertext,
                context_cipher, context_as_of, created_at, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            &[
                &belief.id,
                &belief.bank_id,
                &belief.subject_id,
                &key,
                &cipher,
                &context_cipher,
                &context_as_of,
                &belief.created_at,
                &updated_at,
            ],
        )
        .map_err(|e| e.to_string()),
    )?;
    for (entry_id, entry) in &entries {
        insert_entry_pg(tx, entry_id, &belief.id, entry, &ts)?;
    }
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, epistemic_kind, confidence,
            actor, detail_json, created_at
         ) VALUES ($1, $2, 'belief_observe', $3, 'belief', $4::float8, $5, $6, $7)",
        &[
            &audit_id,
            &belief.bank_id,
            &belief.id,
            &last_entry.confidence,
            &actor,
            &audit_detail,
            &ts,
        ],
    )
    .am("belief audit insert")?;
    crate::send_queue_postgres::queue_if_passed(tx, &belief.bank_id, "belief", &belief.id, actor)
}

/// Append one confidence entry + `updated_at` sync + audit on Postgres.
///
/// `context_cipher` / `context_stats` are `None` when the caller omitted a
/// context: the stored context is preserved and no context telemetry is added.
pub(crate) fn append_confidence_postgres_tx(
    tx: &mut PgTransaction<'_>,
    bank_id: &str,
    belief_id: &str,
    entry: &ConfidenceEntry,
    actor: &str,
    context_cipher: Option<&str>,
    context_stats: Option<&serde_json::Value>,
) -> Result<(), AmError> {
    let ts = now_iso();
    let entry_id = unique_entry_id(belief_id, &entry.as_of);
    let audit_id = format!("audit-{belief_id}-{entry_id}");
    let subject_sql = "SELECT subject_id, COALESCE(updated_at, created_at) FROM beliefs
         WHERE id = $1 AND bank_id = $2";
    // Read before the subject lock: an erasure that commits during the wait
    // deletes the row, and only this subject then shows that it was erased.
    let named: Option<String> = tx
        .query_opt(subject_sql, &[&belief_id, &bank_id])
        .am("belief subject before its lock")?
        .map(|r| r.get(0));
    let current: Option<(String, String)> =
        locked_row_tx(tx, "beliefs", bank_id, belief_id, subject_sql)?
            .map(|r| (r.get(0), r.get(1)));
    let subject = current
        .as_ref()
        .map(|(subject, _)| subject)
        .or(named.as_ref());
    if let Some(subject) = subject
        && subject_is_shredded_postgres_tx(tx, bank_id, subject)?
    {
        return Err(crate::item_persist::shredded_subject_err());
    }
    let Some((_, stamp)) = current else {
        return Err(belief_not_found(belief_id));
    };
    if let Some(cipher) = context_cipher {
        tx.execute(
            "UPDATE beliefs SET context_cipher = $1 WHERE id = $2 AND bank_id = $3",
            &[&cipher, &belief_id, &bank_id],
        )
        .am("belief context replace")?;
    }
    insert_entry_pg(tx, &entry_id, belief_id, entry, &ts)?;
    // GREATEST keeps the change stamp monotonic: an entry whose `as_of` is
    // older than the current stamp (for example a late-arriving observation
    // after a correction) must never move `updated_at` backwards, or the
    // change feed (`COALESCE(updated_at, created_at) > watermark`) stops
    // selecting the row.
    tx.execute(
        "UPDATE beliefs
         SET updated_at = GREATEST(COALESCE(updated_at, created_at),
                                   (SELECT MAX(as_of) FROM belief_confidence_entries
                                    WHERE belief_id = $1))
         WHERE id = $1 AND bank_id = $2",
        &[&belief_id, &bank_id],
    )
    .am("belief updated_at sync")?;
    let entry_count: usize = tx
        .query_one(
            "SELECT COUNT(*)::bigint FROM belief_confidence_entries WHERE belief_id = $1",
            &[&belief_id],
        )
        .am("belief entry count")?
        .get::<_, i64>(0)
        .try_into()
        .expect("trajectory length fits usize");
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, epistemic_kind, confidence,
            actor, detail_json, created_at
         ) VALUES ($1, $2, 'belief_observe', $3, 'belief', $4::float8, $5, $6, $7)",
        &[
            &audit_id,
            &bank_id,
            &belief_id,
            &entry.confidence,
            &actor,
            &belief_audit_detail(
                "appended",
                entry.confidence,
                entry.source_type.as_str(),
                entry_count,
                context_stats,
            ),
            &ts,
        ],
    )
    .am("belief audit append")?;
    let queue = if later_second(&entry.as_of, &stamp) {
        crate::send_queue_postgres::queue_if_passed
    } else {
        crate::send_queue_postgres::queue_unmoved
    };
    queue(tx, bank_id, "belief", belief_id, actor)
}

pub(crate) fn belief_not_found(belief_id: &str) -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        format!("belief `{belief_id}` not found in bank"),
    )
}

/// Newest trajectory entry by `as_of`.
fn newest_entry(belief: &BeliefObject) -> &ConfidenceEntry {
    belief
        .confidence_history
        .iter()
        .max_by(|a, b| a.as_of.cmp(&b.as_of))
        .expect("create validates a non-empty trajectory")
}

#[path = "belief_entry_insert.rs"]
mod belief_entry_insert;

use self::belief_entry_insert::{insert_entry_pg, insert_entry_sqlite};

#[cfg(test)]
#[path = "belief_tx_tests.rs"]
mod belief_tx_tests;
