// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres sync-protocol *state* SQL bodies
//! behind the `SyncStore` impl: the per-bank mutation
//! journal reads and guards, the opaque cursor tokens, the LWW conflict
//! journal, and the dead-letter quarantine.
//!
//! ## Owns
//! - Postgres SQL bodies for journal/cursor/conflict/dead-letter sync state
//!
//! ## Does not own
//! - The `SyncStore for PostgresStore` impl block (`postgres_sync`), which
//!   delegates to these bodies
//! - The journal *append* transaction and the change-feed SQL
//!   (`postgres_sync_records`)
//! - Task/failure history sync persistence (`postgres_sync_history`)
//! - SQLite sync state SQL (`sqlite_sync_state`)
//!
//! ## Boundary
//!
//! Changes to Postgres sync state SQL should normally require changes here.
//! Changes to apply or conflict policy should not.
//!
//! Keep this module focused on Postgres sync state persistence.

use crate::bank_slot::subject_key_destroyed;
use crate::copy_owner::{REOPENED_OWNER, REOPENED_TEXT, encoded};
use crate::late_copy::{LateCopy, lock_copies, lock_unnamed_copies, recheck_postgres};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_sync_rows::{limit_i64, read_conflict_row, read_dlq_row, read_journal_row};
use crate::sync_store::{CONFLICT_COLS, DLQ_COLS, JOURNAL_COLS};
use crate::sync_store::{DeadLetterStatus, SyncConflictRow, SyncDeadLetterRow, SyncJournalRow};
use clio_types::{AmError, ErrorCode};

/// Postgres body of `SyncStore::journal_get`: one journal row by mutation id.
pub(crate) fn journal_get_pg(
    store: &PostgresStore,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<Option<SyncJournalRow>, AmError> {
    store.with_client(|client| {
        let row = client
            .query_opt(
                &format!(
                    "SELECT {JOURNAL_COLS} FROM sync_mutations \
                     WHERE bank_id = $1 AND sync_mutation_id = $2"
                ),
                &[&bank_id, &sync_mutation_id],
            )
            .am("sync journal get")?;
        Ok(row.as_ref().map(read_journal_row))
    })
}

/// Postgres body of `SyncStore::journal_page_since`: journal rows past `seq`.
///
/// The driver loads a whole result set, so the read runs in two steps: the
/// stored payload size of each candidate row first, then the full rows up to
/// the one that reaches `max_bytes`.
pub(crate) fn journal_page_since_pg(
    store: &PostgresStore,
    bank_id: &str,
    since_seq: i64,
    limit: usize,
    max_bytes: usize,
) -> Result<Vec<SyncJournalRow>, AmError> {
    let since = i32::try_from(since_seq)
        .map_err(|_| AmError::new(ErrorCode::OutOfRange, "seq out of range"))?;
    store.with_client(|client| {
        let sizes = client
            .query(
                "SELECT seq, COALESCE(octet_length(content_sealed), 0)::bigint \
                 + COALESCE(octet_length(admission_receipt), 0)::bigint \
                 FROM sync_mutations WHERE bank_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
                &[&bank_id, &since, &limit_i64(limit)],
            )
            .am("sync journal list sizes")?;
        let mut last = None;
        let mut bytes = 0usize;
        for size in &sizes {
            last = Some(size.get::<_, i32>(0));
            let len = usize::try_from(size.get::<_, i64>(1)).unwrap_or(usize::MAX);
            bytes = bytes.saturating_add(len);
            if bytes >= max_bytes {
                break;
            }
        }
        let Some(last) = last else {
            return Ok(Vec::new());
        };
        let rows = client
            .query(
                &format!(
                    "SELECT {JOURNAL_COLS} FROM sync_mutations \
                     WHERE bank_id = $1 AND seq > $2 AND seq <= $3 ORDER BY seq"
                ),
                &[&bank_id, &since, &last],
            )
            .am("sync journal list")?;
        Ok(rows.iter().map(read_journal_row).collect())
    })
}

/// Postgres body of `SyncStore::journal_max_seq`: the per-bank high-water seq.
pub(crate) fn journal_max_seq_pg(store: &PostgresStore, bank_id: &str) -> Result<i64, AmError> {
    store.with_client(|client| {
        let max: i32 = client
            .query_one(
                "SELECT COALESCE(MAX(seq), 0) FROM sync_mutations WHERE bank_id = $1",
                &[&bank_id],
            )
            .am("sync journal max seq")?
            .get(0);
        Ok(i64::from(max))
    })
}

/// Postgres body of `SyncStore::journal_apply_guard_hit`: idempotency probe.
pub(crate) fn journal_apply_guard_hit_pg(
    store: &PostgresStore,
    bank_id: &str,
    entity_kind: &str,
    entity_id: &str,
    op: &str,
    content_hash: &str,
) -> Result<bool, AmError> {
    store.with_client(|client| {
        let row = client
            .query_opt(
                "SELECT 1 FROM sync_mutations WHERE bank_id = $1 AND entity_kind = $2 \
                 AND entity_id = $3 AND op = $4 AND content_hash = $5 LIMIT 1",
                &[&bank_id, &entity_kind, &entity_id, &op, &content_hash],
            )
            .am("sync journal apply guard")?;
        Ok(row.is_some())
    })
}

/// Postgres body of `SyncStore::cursor_get`: the peer's opaque cursor token.
pub(crate) fn cursor_get_pg(
    store: &PostgresStore,
    bank_id: &str,
    peer_label: &str,
) -> Result<Option<String>, AmError> {
    store.with_client(|client| {
        let row = client
            .query_opt(
                "SELECT cursor_token FROM sync_cursors WHERE bank_id = $1 AND peer_id = $2",
                &[&bank_id, &peer_label],
            )
            .am("sync cursor get")?;
        Ok(row.map(|r| r.get(0)))
    })
}

/// Postgres body of `SyncStore::cursor_set`: upsert the peer's cursor token.
pub(crate) fn cursor_set_pg(
    store: &PostgresStore,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    store.with_client(|client| {
        let mut tx = client.transaction().am("sync cursor begin")?;
        cursor_put(&mut tx, bank_id, peer_label, token)?;
        tx.commit().am("sync cursor commit")
    })
}

/// Store the cursor `peer_label` inside the transaction of its caller.
pub(crate) fn cursor_put(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    let now = crate::migrate::now_iso8601();
    let token = crate::push_watermark::kept_token_postgres(tx, bank_id, peer_label, token)?;
    tx.execute(
        "INSERT INTO sync_cursors (bank_id, peer_id, cursor_token, created_at, \
         updated_at) VALUES ($1, $2, $3, $4, $4) \
         ON CONFLICT (bank_id, peer_id) DO UPDATE SET \
         cursor_token = excluded.cursor_token, updated_at = excluded.updated_at",
        &[&bank_id, &peer_label, &token, &now],
    )
    .am("sync cursor set")?;
    Ok(())
}

/// Postgres body of `SyncStore::conflict_insert`: append one LWW loser row.
pub(crate) fn conflict_insert_pg(
    store: &PostgresStore,
    row: &SyncConflictRow,
) -> Result<(), AmError> {
    store.with_client(|client| {
        let mut tx = client.transaction().am("sync conflict begin")?;
        lock_unnamed_copies(&mut tx)?;
        tx.execute(
            "INSERT INTO sync_conflicts (bank_id, entity_kind, entity_id, \
                 winner_mutation_id, loser_mutation_id, winner_transaction_time, \
                 loser_transaction_time, winner_device_id, loser_device_id, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (bank_id, loser_mutation_id) DO NOTHING",
            &[
                &row.bank_id,
                &row.entity_kind,
                &row.entity_id,
                &row.winner_mutation_id,
                &row.loser_mutation_id,
                &row.winner_transaction_time,
                &row.loser_transaction_time,
                &row.winner_device_id,
                &row.loser_device_id,
                &row.created_at,
            ],
        )
        .am("sync conflict insert")?;
        crate::late_conflict::recheck_conflict_postgres(&mut tx, row)?;
        tx.commit().am("sync conflict commit")
    })
}

/// Postgres body of `SyncStore::conflict_list`: newest losers for a bank.
pub(crate) fn conflict_list_pg(
    store: &PostgresStore,
    bank_id: &str,
    limit: usize,
) -> Result<Vec<SyncConflictRow>, AmError> {
    store.with_client(|client| {
        let rows = client
            .query(
                &format!(
                    "SELECT {CONFLICT_COLS} FROM sync_conflicts \
                     WHERE bank_id = $1 ORDER BY created_at DESC, loser_mutation_id LIMIT $2"
                ),
                &[&bank_id, &limit_i64(limit)],
            )
            .am("sync conflict list")?;
        Ok(rows.iter().map(read_conflict_row).collect())
    })
}

/// Postgres body of `SyncStore::conflict_count`: the bank's loser count.
pub(crate) fn conflict_count_pg(store: &PostgresStore, bank_id: &str) -> Result<i64, AmError> {
    store.with_client(|client| {
        let n: i64 = client
            .query_one(
                "SELECT COUNT(*)::bigint FROM sync_conflicts WHERE bank_id = $1",
                &[&bank_id],
            )
            .am("sync conflict count")?
            .get(0);
        Ok(n)
    })
}

/// Postgres body of `SyncStore::dead_letter_open`: open/reopen a DLQ row. A
/// reopen keeps the first envelope, except that the erased marker
/// ([`crate::ERASED_SYNC_PAYLOAD`]) always replaces it. A row without
/// content keeps its text ([`REOPENED_TEXT`]). An operator-acked row
/// stays acked: a redelivery of its id never reopens it.
pub(crate) fn dead_letter_open_pg(
    store: &PostgresStore,
    row: &SyncDeadLetterRow,
    unnamed: bool,
) -> Result<(), AmError> {
    let now = crate::migrate::now_iso8601();
    let kms = store.kms().as_ref();
    let copy = [LateCopy::letter(row, unnamed, kms)?];
    store.with_client(|client| {
        let mut tx = client.transaction().am("sync dlq begin")?;
        // An erasure locks its subject before it blanks the row a reopen updates,
        // so the subject comes first here too.
        lock_copies(&mut tx, &copy)?;
        tx.execute(
            &format!(
                "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, \
                 detail, envelope_json, status, first_seen, last_error, updated_at, copy_owner) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $11) \
                 ON CONFLICT (bank_id, sync_mutation_id) DO UPDATE SET \
                 reason_code = excluded.reason_code, {REOPENED_TEXT}, \
                 envelope_json = CASE WHEN excluded.envelope_json = $10 \
                   THEN excluded.envelope_json ELSE sync_dead_letter.envelope_json END, \
                 status = CASE WHEN sync_dead_letter.status = 'acked_skip' \
                   THEN sync_dead_letter.status ELSE excluded.status END, \
                 updated_at = excluded.updated_at, copy_owner = {REOPENED_OWNER}"
            ),
            &[
                &row.sync_mutation_id,
                &row.bank_id,
                &row.reason_code,
                &row.detail,
                &row.envelope_json,
                &row.status.as_str(),
                &row.first_seen,
                &row.last_error,
                &now,
                &crate::ERASED_SYNC_PAYLOAD,
                &encoded(row.copy_owner.as_ref(), kms)?,
            ],
        )
        .am("sync dlq open")?;
        recheck_postgres(&mut tx, kms, &copy[0])?;
        tx.commit().am("sync dlq commit")
    })
}

/// Postgres body of `SyncStore::dead_letter_status`: one DLQ row's status.
pub(crate) fn dead_letter_status_pg(
    store: &PostgresStore,
    bank_id: &str,
    sync_mutation_id: &str,
) -> Result<Option<DeadLetterStatus>, AmError> {
    store.with_client(|client| {
        let row = client
            .query_opt(
                "SELECT status FROM sync_dead_letter WHERE bank_id = $1 AND sync_mutation_id = $2",
                &[&bank_id, &sync_mutation_id],
            )
            .am("sync dlq status")?;
        Ok(row.map(|r| DeadLetterStatus::parse(r.get(0)).unwrap_or(DeadLetterStatus::Open)))
    })
}

/// Postgres body of `SyncStore::dead_letter_ack_skip`: ack an open DLQ row.
pub(crate) fn dead_letter_ack_skip_pg(
    store: &PostgresStore,
    bank_id: &str,
    sync_mutation_id: &str,
    at: &str,
) -> Result<bool, AmError> {
    store.with_client(|client| {
        let n = client
            .execute(
                "UPDATE sync_dead_letter SET status = 'acked_skip', updated_at = $3 \
                 WHERE bank_id = $1 AND sync_mutation_id = $2 AND status = 'open'",
                &[&bank_id, &sync_mutation_id, &at],
            )
            .am("sync dlq ack skip")?;
        Ok(n > 0)
    })
}

/// Postgres body of `SyncStore::dead_letter_list`: DLQ rows in a status.
pub(crate) fn dead_letter_list_pg(
    store: &PostgresStore,
    bank_id: &str,
    status: DeadLetterStatus,
    limit: usize,
) -> Result<Vec<SyncDeadLetterRow>, AmError> {
    store.with_client(|client| {
        let rows = client
            .query(
                &format!(
                    "SELECT {DLQ_COLS} FROM sync_dead_letter \
                     WHERE bank_id = $1 AND status = $2 ORDER BY first_seen LIMIT $3"
                ),
                &[&bank_id, &status.as_str(), &limit_i64(limit)],
            )
            .am("sync dlq list")?;
        Ok(rows.iter().map(read_dlq_row).collect())
    })
}

/// Postgres body of `SyncStore::dead_letter_open_banks`: the banks with an
/// open DLQ row for one id. It reads no envelope.
pub(crate) fn dead_letter_open_banks_pg(
    store: &PostgresStore,
    sync_mutation_id: &str,
) -> Result<Vec<String>, AmError> {
    store.with_client(|client| {
        let rows = client
            .query(
                "SELECT bank_id FROM sync_dead_letter \
                 WHERE sync_mutation_id = $1 AND status = $2 ORDER BY bank_id",
                &[&sync_mutation_id, &DeadLetterStatus::Open.as_str()],
            )
            .am("sync dlq open banks")?;
        Ok(rows.iter().map(|row| row.get(0)).collect())
    })
}

/// Postgres body of `SyncStore::dead_letter_count`: DLQ rows in a status.
pub(crate) fn dead_letter_count_pg(
    store: &PostgresStore,
    bank_id: &str,
    status: DeadLetterStatus,
) -> Result<i64, AmError> {
    store.with_client(|client| {
        let n: i64 = client
            .query_one(
                "SELECT COUNT(*)::bigint FROM sync_dead_letter \
                 WHERE bank_id = $1 AND status = $2",
                &[&bank_id, &status.as_str()],
            )
            .am("sync dlq count")?
            .get(0);
        Ok(n)
    })
}

/// Postgres body of `SyncStore::subject_is_shredded`: the erasure probe.
pub(crate) fn subject_is_shredded_pg(
    store: &PostgresStore,
    bank_id: &str,
    subject_id: &str,
) -> Result<bool, AmError> {
    let status: Option<String> = store.with_client(|client| {
        let row = client
            .query_one(
                "SELECT COALESCE(
                    (SELECT status FROM subject_bank_keys WHERE bank_id = $1 AND subject_id = $2),
                    (SELECT status FROM subject_keys WHERE subject_id = $2))",
                &[&bank_id, &subject_id],
            )
            .am("sync shredded probe")?;
        Ok(row.get(0))
    })?;
    // With no key row, a destroyed key slot still refuses its subject.
    match status {
        Some(status) => Ok(status == "shredded"),
        None => subject_key_destroyed(store.kms().as_ref(), bank_id, subject_id),
    }
}

/// Postgres body of `SyncStore::persona_context_erased`: the bank-level
/// persona-context erasure probe (`persona_erase_tombstones`).
pub(crate) fn persona_context_erased_pg(
    store: &PostgresStore,
    bank_id: &str,
) -> Result<bool, AmError> {
    store.with_client(|client| {
        let row = client
            .query_opt(
                "SELECT 1 FROM persona_erase_tombstones WHERE bank_id = $1",
                &[&bank_id],
            )
            .am("sync persona erasure probe")?;
        Ok(row.is_some())
    })
}

#[cfg(test)]
#[path = "postgres_sync_state_tests.rs"]
mod postgres_sync_state_tests;
