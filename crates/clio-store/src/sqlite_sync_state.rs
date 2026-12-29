// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite sync-protocol *state* SQL bodies
//! behind the `SyncStore` impl: the per-bank mutation
//! journal reads and guards, the opaque cursor tokens, the LWW conflict
//! journal, and the dead-letter quarantine.
//!
//! ## Owns
//! - SQLite SQL bodies for journal/cursor/conflict/dead-letter sync state
//!
//! ## Does not own
//! - The `SyncStore for SqliteStore` impl block (`sqlite_sync`), which
//!   delegates to these bodies
//! - The journal *append* transaction and the change-feed SQL (`sync_records`)
//! - Task/failure history sync persistence (`sqlite_sync_history`)
//! - Postgres sync state SQL (`postgres_sync_state`)
//!
//! ## Boundary
//!
//! Changes to SQLite sync state SQL should normally require changes here.
//! Changes to apply or conflict policy should not.
//!
//! Keep this module focused on SQLite sync state persistence.

use crate::bank_slot::subject_key_destroyed;
use crate::copy_owner::{REOPENED_OWNER, REOPENED_TEXT, encoded};
use crate::late_copy::{LateCopy, recheck_sqlite};
use crate::migrate::{IntoAmError, now_iso8601};
use crate::sqlite::SqliteStore;
use crate::sqlite_sync_rows::{read_conflict_row, read_dlq_row, read_journal_row};
use crate::sync_store::{CONFLICT_COLS, DLQ_COLS, JOURNAL_COLS};
use crate::sync_store::{DeadLetterStatus, SyncConflictRow, SyncDeadLetterRow, SyncJournalRow};
use clio_types::AmError;
use rusqlite::{OptionalExtension, params};

/// A `usize` row limit as a SQLite `LIMIT` value. A plain cast wraps a value
/// above `i64::MAX` to a negative number, and SQLite reads a negative `LIMIT`
/// as no limit at all; saturate instead, as the Postgres path does.
fn limit_i64(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// SQLite body of `SyncStore::journal_get`: one journal row by mutation id.
pub(crate) fn journal_get_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<Option<SyncJournalRow>, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            &format!(
                "SELECT {JOURNAL_COLS} FROM sync_mutations \
                      WHERE bank_id = ?1 AND sync_mutation_id = ?2"
            ),
            params![bank_id, sync_mutation_id],
            read_journal_row,
        )
        .optional()
        .am("sync journal get")
    })
}

/// SQLite body of `SyncStore::journal_page_since`: journal rows past `seq`.
///
/// Rows are stepped one at a time, so the read stops at `max_bytes` of stored
/// payload without loading the rows after it.
pub(crate) fn journal_page_since_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    since_seq: i64,
    limit: usize,
    max_bytes: usize,
) -> Result<Vec<SyncJournalRow>, AmError> {
    store.with_conn(|conn| {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {JOURNAL_COLS} FROM sync_mutations \
                 WHERE bank_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3"
            ))
            .am("sync journal list prepare")?;
        let mapped = stmt
            .query_map(
                params![bank_id, since_seq, limit_i64(limit)],
                read_journal_row,
            )
            .am("sync journal list query")?;
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        for row in mapped {
            let row = row.am("sync journal list map")?;
            bytes = bytes.saturating_add(row.stored_bytes());
            rows.push(row);
            if bytes >= max_bytes {
                break;
            }
        }
        Ok(rows)
    })
}

/// SQLite body of `SyncStore::journal_max_seq`: the per-bank high-water seq.
pub(crate) fn journal_max_seq_sqlite(store: &SqliteStore, bank_id: &str) -> Result<i64, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM sync_mutations WHERE bank_id = ?1",
            params![bank_id],
            |r| r.get(0),
        )
        .am("sync journal max seq")
    })
}

/// SQLite body of `SyncStore::journal_apply_guard_hit`: the idempotency probe.
pub(crate) fn journal_apply_guard_hit_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    entity_kind: &str,
    entity_id: &str,
    op: &str,
    content_hash: &str,
) -> Result<bool, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT 1 FROM sync_mutations WHERE bank_id = ?1 AND entity_kind = ?2 \
             AND entity_id = ?3 AND op = ?4 AND content_hash = ?5 LIMIT 1",
            params![bank_id, entity_kind, entity_id, op, content_hash],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map(|hit| hit.is_some())
        .am("sync journal apply guard")
    })
}

/// SQLite body of `SyncStore::cursor_get`: the peer's opaque cursor token.
pub(crate) fn cursor_get_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    peer_label: &str,
) -> Result<Option<String>, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT cursor_token FROM sync_cursors WHERE bank_id = ?1 AND peer_id = ?2",
            params![bank_id, peer_label],
            |r| r.get(0),
        )
        .optional()
        .am("sync cursor get")
    })
}

/// SQLite body of `SyncStore::cursor_set`: upsert the peer's cursor token.
pub(crate) fn cursor_set_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    store.with_conn(|conn| {
        let tx = crate::subject_slot::begin_subject_write(conn, "sync cursor begin")?;
        cursor_put(&tx, bank_id, peer_label, token)?;
        tx.commit().am("sync cursor commit")
    })
}

/// Store the cursor `peer_label` inside the transaction of its caller.
pub(crate) fn cursor_put(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    let token = crate::push_watermark::kept_token_sqlite(tx, bank_id, peer_label, token)?;
    tx.execute(
        "INSERT INTO sync_cursors (bank_id, peer_id, cursor_token, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?4) \
         ON CONFLICT (bank_id, peer_id) DO UPDATE SET \
         cursor_token = excluded.cursor_token, updated_at = excluded.updated_at",
        params![bank_id, peer_label, token, now_iso8601()],
    )
    .am("sync cursor set")?;
    Ok(())
}

/// SQLite body of `SyncStore::conflict_insert`: append one LWW loser row.
pub(crate) fn conflict_insert_sqlite(
    store: &SqliteStore,
    row: &SyncConflictRow,
) -> Result<(), AmError> {
    store.with_conn(|conn| {
        let tx = crate::subject_slot::begin_subject_write(conn, "sync conflict begin")?;
        tx.execute(
            "INSERT OR IGNORE INTO sync_conflicts (bank_id, entity_kind, entity_id, \
             winner_mutation_id, loser_mutation_id, winner_transaction_time, \
             loser_transaction_time, winner_device_id, loser_device_id, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                row.bank_id,
                row.entity_kind,
                row.entity_id,
                row.winner_mutation_id,
                row.loser_mutation_id,
                row.winner_transaction_time,
                row.loser_transaction_time,
                row.winner_device_id,
                row.loser_device_id,
                row.created_at,
            ],
        )
        .am("sync conflict insert")?;
        crate::late_conflict::recheck_conflict_sqlite(&tx, row)?;
        tx.commit().am("sync conflict commit")
    })
}

/// SQLite body of `SyncStore::conflict_list`: newest losers for a bank.
pub(crate) fn conflict_list_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    limit: usize,
) -> Result<Vec<SyncConflictRow>, AmError> {
    store.with_conn(|conn| {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {CONFLICT_COLS} FROM sync_conflicts \
                     WHERE bank_id = ?1 ORDER BY created_at DESC, loser_mutation_id LIMIT ?2"
            ))
            .am("sync conflict list prepare")?;
        let mapped = stmt
            .query_map(params![bank_id, limit_i64(limit)], read_conflict_row)
            .am("sync conflict list query")?
            .collect::<Result<Vec<_>, _>>()
            .am("sync conflict list map")?;
        Ok(mapped)
    })
}

/// SQLite body of `SyncStore::conflict_count`: the bank's loser count.
pub(crate) fn conflict_count_sqlite(store: &SqliteStore, bank_id: &str) -> Result<i64, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM sync_conflicts WHERE bank_id = ?1",
            params![bank_id],
            |r| r.get(0),
        )
        .am("sync conflict count")
    })
}

/// SQLite body of `SyncStore::dead_letter_open`: open/reopen a DLQ row. A
/// reopen keeps the first envelope, except that the erased marker
/// ([`crate::ERASED_SYNC_PAYLOAD`]) always replaces it: a mutation refused
/// for an erased subject must not keep the content an earlier refusal stored.
/// A row without content keeps its text ([`REOPENED_TEXT`]).
/// An operator-acked row stays acked: a redelivery of its id never reopens it.
pub(crate) fn dead_letter_open_sqlite(
    store: &SqliteStore,
    row: &SyncDeadLetterRow,
    unnamed: bool,
) -> Result<(), AmError> {
    let now = now_iso8601();
    let kms = store.kms().as_ref();
    store.with_conn(|conn| {
        let tx = crate::subject_slot::begin_subject_write(conn, "sync dlq begin")?;
        let first_seen: String = tx
            .query_row(
                "SELECT first_seen FROM sync_dead_letter \
                 WHERE bank_id = ?1 AND sync_mutation_id = ?2",
                params![row.bank_id, row.sync_mutation_id],
                |r| r.get(0),
            )
            .optional()
            .am("sync dlq first-seen probe")?
            .unwrap_or_else(|| row.first_seen.clone());
        let status = row.status.as_str();
        tx.execute(
            &format!(
                "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail, \
             envelope_json, status, first_seen, last_error, updated_at, copy_owner) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?11) \
             ON CONFLICT (bank_id, sync_mutation_id) DO UPDATE SET \
             reason_code = excluded.reason_code, {REOPENED_TEXT}, \
             envelope_json = CASE WHEN excluded.envelope_json = ?10 \
               THEN excluded.envelope_json ELSE sync_dead_letter.envelope_json END, \
             status = CASE WHEN sync_dead_letter.status = 'acked_skip' \
               THEN sync_dead_letter.status ELSE excluded.status END, \
             updated_at = excluded.updated_at, copy_owner = {REOPENED_OWNER}"
            ),
            params![
                row.sync_mutation_id,
                row.bank_id,
                row.reason_code,
                row.detail,
                row.envelope_json,
                status,
                first_seen,
                row.last_error,
                now,
                crate::ERASED_SYNC_PAYLOAD,
                encoded(row.copy_owner.as_ref(), kms)?,
            ],
        )
        .am("sync dlq upsert")?;
        recheck_sqlite(&tx, kms, &LateCopy::letter(row, unnamed, kms)?)?;
        tx.commit().am("sync dlq commit")?;
        Ok(())
    })
}

/// SQLite body of `SyncStore::dead_letter_status`: one DLQ row's status.
pub(crate) fn dead_letter_status_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<Option<DeadLetterStatus>, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT status FROM sync_dead_letter WHERE bank_id = ?1 AND sync_mutation_id = ?2",
            params![bank_id, sync_mutation_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map(|status| status.as_deref().and_then(DeadLetterStatus::parse))
        .am("sync dlq status")
    })
}

/// SQLite body of `SyncStore::dead_letter_ack_skip`: ack an open DLQ row.
pub(crate) fn dead_letter_ack_skip_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    sync_mutation_id: &str,
    at: &str,
) -> Result<bool, AmError> {
    store.with_conn(|conn| {
        let changed = conn
            .execute(
                "UPDATE sync_dead_letter SET status = 'acked_skip', updated_at = ?3 \
                 WHERE bank_id = ?1 AND sync_mutation_id = ?2 AND status = 'open'",
                params![bank_id, sync_mutation_id, at],
            )
            .am("sync dlq ack skip")?;
        Ok(changed > 0)
    })
}

/// SQLite body of `SyncStore::dead_letter_list`: DLQ rows in a status.
pub(crate) fn dead_letter_list_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    status: DeadLetterStatus,
    limit: usize,
) -> Result<Vec<SyncDeadLetterRow>, AmError> {
    store.with_conn(|conn| {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {DLQ_COLS} FROM sync_dead_letter \
                     WHERE bank_id = ?1 AND status = ?2 ORDER BY first_seen LIMIT ?3"
            ))
            .am("sync dlq list prepare")?;
        let mapped = stmt
            .query_map(
                params![bank_id, status.as_str(), limit_i64(limit)],
                read_dlq_row,
            )
            .am("sync dlq list query")?
            .collect::<Result<Vec<_>, _>>()
            .am("sync dlq list map")?;
        Ok(mapped)
    })
}

/// SQLite body of `SyncStore::dead_letter_open_banks`: the banks with an open
/// DLQ row for one id. It reads no envelope.
pub(crate) fn dead_letter_open_banks_sqlite(
    store: &SqliteStore,
    sync_mutation_id: &str,
) -> Result<Vec<String>, AmError> {
    store.with_conn(|conn| {
        conn.prepare(
            "SELECT bank_id FROM sync_dead_letter \
             WHERE sync_mutation_id = ?1 AND status = ?2 ORDER BY bank_id",
        )
        .and_then(|mut stmt| {
            stmt.query_map(
                params![sync_mutation_id, DeadLetterStatus::Open.as_str()],
                |r| r.get(0),
            )?
            .collect()
        })
        .am("sync dlq open banks")
    })
}

/// SQLite body of `SyncStore::dead_letter_count`: DLQ rows in a status.
pub(crate) fn dead_letter_count_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    status: DeadLetterStatus,
) -> Result<i64, AmError> {
    store.with_conn(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM sync_dead_letter WHERE bank_id = ?1 AND status = ?2",
            params![bank_id, status.as_str()],
            |r| r.get(0),
        )
        .am("sync dlq count")
    })
}

/// SQLite body of `SyncStore::subject_is_shredded`: the erasure probe.
pub(crate) fn subject_is_shredded_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    let status: Option<String> = store.with_conn(|conn| {
        conn.query_row(
            "SELECT COALESCE(
                (SELECT status FROM subject_bank_keys WHERE bank_id = ?1 AND subject_id = ?2),
                (SELECT status FROM subject_keys WHERE subject_id = ?2))",
            params![bank_id, subject_id],
            |r| r.get(0),
        )
        .am("sync shredded probe")
    })?;
    // With no key row, a destroyed key slot still refuses its subject.
    match status {
        Some(status) => Ok(status == "shredded"),
        None => subject_key_destroyed(store.kms().as_ref(), bank_id, subject_id),
    }
}

/// SQLite body of `SyncStore::persona_context_erased`: the bank-level
/// persona-context erasure probe (`persona_erase_tombstones`).
pub(crate) fn persona_context_erased_sqlite(
    store: &SqliteStore,
    bank_id: &str,
) -> Result<bool, AmError> {
    store.with_conn(|conn| {
        let hit: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM persona_erase_tombstones WHERE bank_id = ?1",
                params![bank_id],
                |r| r.get(0),
            )
            .optional()
            .am("sync persona erasure probe")?;
        Ok(hit.is_some())
    })
}

#[cfg(test)]
#[path = "sqlite_sync_state_tests.rs"]
mod sqlite_sync_state_tests;
