// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the dead letters a sync server keeps for the
//! mutations its push route refuses: the content-free envelope they carry, the
//! limit one bank may hold, the one statement per backend that holds it, and the
//! one-time pass over the rows an earlier release stored whole.
//!
//! ## Owns
//! - [`REFUSED_SYNC_PAYLOAD`], the envelope of a refused push
//! - [`REFUSED_PUSH_MAX_ROWS`] and [`REFUSED_PUSH_MAX_BYTES`]
//! - The SQLite and Postgres bodies of `SyncStore::dead_letter_open_refused`
//! - The pass an open runs once over the refusals of earlier releases
//!
//! ## Does not own
//! - The uncapped dead letter a node keeps for a row it pulled
//!   (`sqlite_sync_state`, `postgres_sync_state`)
//! - The erased marker and the envelope readers (`erase_sync_copies`)
//! - Which mutations a push refuses (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to what a refused push may store should normally require changes
//! here. Changes to pulled dead letters should not.
//!
//! Keep this module focused on refused-push dead letters.

use crate::ERASED_SYNC_PAYLOAD;
use crate::migrate::{IntoAmError, now_iso, now_iso8601};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sync_store::SyncDeadLetterRow;
use clio_types::AmError;
use rusqlite::params;

/// The envelope of a dead letter for a refused push. The sending node still
/// holds the record, so the server keeps the refusal and not the content.
/// Unlike [`ERASED_SYNC_PAYLOAD`] it never replaces an envelope already stored.
pub const REFUSED_SYNC_PAYLOAD: &str = r#"{"refused":true}"#;

/// Open content-free dead letters one bank may hold. The largest batch a
/// client sends is 1600 mutations (200 for each of 8 record kinds), so one
/// batch that is refused whole is still recorded whole.
pub const REFUSED_PUSH_MAX_ROWS: i64 = 2_000;

/// Bytes those rows may hold together: about 1 KiB for each of
/// [`REFUSED_PUSH_MAX_ROWS`], twice what an ordinary refusal takes. It bounds
/// the mutation id, which the sender chooses.
pub const REFUSED_PUSH_MAX_BYTES: i64 = 2 * 1024 * 1024;

/// The sender-dependent bytes of one row, counted as the statements count the
/// stored ones.
fn row_bytes(row: &SyncDeadLetterRow) -> i64 {
    let bytes = row.sync_mutation_id.len() + row.detail.len() + row.envelope_json.len();
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// The SQLite statement. The limit and the write are one statement, so nothing
/// can land between them. The counted rows are named by the literal
/// predicate of `sync_dead_letter_bank_id_content_free_inx`; a bound value there
/// would keep the planner from using that index.
const REFUSE_SQLITE: &str = r#"INSERT INTO sync_dead_letter (sync_mutation_id, bank_id,
      reason_code, detail, envelope_json, status, first_seen, updated_at)
    SELECT ?1, ?2, ?3, ?4, ?5, 'open', ?6, ?7
    WHERE EXISTS (SELECT 1 FROM sync_dead_letter WHERE sync_mutation_id = ?1 AND bank_id = ?2)
      OR (SELECT COUNT(*) < ?8 AND COALESCE(SUM(LENGTH(CAST(sync_mutation_id AS BLOB))
            + LENGTH(CAST(detail AS BLOB)) + LENGTH(CAST(envelope_json AS BLOB))), 0) <= ?9
          FROM sync_dead_letter
          WHERE bank_id = ?2
            AND status = 'open' AND envelope_json IN ('{"erased":true}', '{"refused":true}'))
    ON CONFLICT (bank_id, sync_mutation_id) DO UPDATE SET
      reason_code = excluded.reason_code,
      detail = CASE WHEN sync_dead_letter.envelope_json = ?10
        THEN sync_dead_letter.detail ELSE excluded.detail END,
      envelope_json = CASE WHEN excluded.envelope_json = ?10
        THEN excluded.envelope_json ELSE sync_dead_letter.envelope_json END,
      copy_owner = CASE WHEN excluded.envelope_json = ?10
        THEN NULL ELSE sync_dead_letter.copy_owner END,
      last_error = NULL, updated_at = excluded.updated_at"#;

/// The Postgres statement, with the same rules as [`REFUSE_SQLITE`].
const REFUSE_PG: &str = r#"INSERT INTO sync_dead_letter (sync_mutation_id, bank_id,
      reason_code, detail, envelope_json, status, first_seen, updated_at)
    SELECT $1::text, $2::text, $3::text, $4::text, $5::text, 'open', $6::text, $7::text
    WHERE EXISTS (SELECT 1 FROM sync_dead_letter WHERE sync_mutation_id = $1 AND bank_id = $2)
      OR (SELECT COUNT(*) < $8::bigint
            AND COALESCE(SUM(OCTET_LENGTH(sync_mutation_id) + OCTET_LENGTH(detail)
            + OCTET_LENGTH(envelope_json)), 0) <= $9::bigint
          FROM sync_dead_letter
          WHERE bank_id = $2
            AND status = 'open' AND envelope_json IN ('{"erased":true}', '{"refused":true}'))
    ON CONFLICT (bank_id, sync_mutation_id) DO UPDATE SET
      reason_code = excluded.reason_code,
      detail = CASE WHEN sync_dead_letter.envelope_json = $10
        THEN sync_dead_letter.detail ELSE excluded.detail END,
      envelope_json = CASE WHEN excluded.envelope_json = $10
        THEN excluded.envelope_json ELSE sync_dead_letter.envelope_json END,
      copy_owner = CASE WHEN excluded.envelope_json = $10
        THEN NULL ELSE sync_dead_letter.copy_owner END,
      last_error = NULL, updated_at = excluded.updated_at"#;

/// SQLite body of `SyncStore::dead_letter_open_refused`.
pub(crate) fn dead_letter_open_refused_sqlite(
    store: &SqliteStore,
    row: &SyncDeadLetterRow,
) -> Result<bool, AmError> {
    store.with_conn(|conn| {
        conn.execute(
            REFUSE_SQLITE,
            params![
                row.sync_mutation_id,
                row.bank_id,
                row.reason_code,
                row.detail,
                row.envelope_json,
                row.first_seen,
                now_iso8601(),
                REFUSED_PUSH_MAX_ROWS,
                REFUSED_PUSH_MAX_BYTES.saturating_sub(row_bytes(row)),
                ERASED_SYNC_PAYLOAD,
            ],
        )
        .map(|written| written > 0)
        .am("sync dlq refused push")
    })
}

/// Postgres body of `SyncStore::dead_letter_open_refused`. A server holds the
/// bank's push lock around this call; two server processes on one database can
/// pass the limit by the rows they write at the same moment, and no further.
pub(crate) fn dead_letter_open_refused_pg(
    store: &PostgresStore,
    row: &SyncDeadLetterRow,
) -> Result<bool, AmError> {
    store.with_client(|client| {
        client
            .execute(
                REFUSE_PG,
                &[
                    &row.sync_mutation_id,
                    &row.bank_id,
                    &row.reason_code,
                    &row.detail,
                    &row.envelope_json,
                    &row.first_seen,
                    &now_iso8601(),
                    &REFUSED_PUSH_MAX_ROWS,
                    &REFUSED_PUSH_MAX_BYTES.saturating_sub(row_bytes(row)),
                    &ERASED_SYNC_PAYLOAD,
                ],
            )
            .map(|written| written > 0)
            .am("sync dlq refused push")
    })
}

/// Blank the dead letters an earlier release's push route stored whole. Only
/// that route wrote these texts, so they tell its rows from the ones a node
/// pulled. They are the released texts, and stay when the route's own change.
const BLANK_RELEASED_REFUSALS: &str = "UPDATE sync_dead_letter
    SET envelope_json = '{\"refused\":true}'
    WHERE envelope_json NOT IN ('{\"erased\":true}', '{\"refused\":true}')
      AND (substr(detail, 1, 35) = 'mutation targets unauthorized bank '
        OR detail IN ('mutation bank not authorized for this token',
          'refused plaintext content: this node stores memory only as client-sealed content, \
           and a plaintext row carries no authenticated envelope, so it cannot be told apart \
           from one a relay fabricated or downgraded from sealed content. Reseal the row on \
           the sending node with a sync key and push again',
          'refused sealed content for a subject a recorded erasure denial covers: the \
           person''s data was erased, so the row is quarantined instead of applied'))";

/// Run [`BLANK_RELEASED_REFUSALS`] in the caller's transaction, once for each
/// database: the setting written with it keeps later opens from reading the
/// table again.
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_released_refusals_sqlite(
    tx: &rusqlite::Transaction<'_>,
) -> Result<(), AmError> {
    let first = tx
        .execute(
            "INSERT INTO schema_settings (key, value, created_at, updated_at)
             VALUES ('released_refusals_blanked', '1', ?1, ?1) ON CONFLICT (key) DO NOTHING",
            params![now_iso()],
        )
        .am("released refusals setting")?;
    if first > 0 {
        tx.execute(BLANK_RELEASED_REFUSALS, [])
            .am("released refusals blank")?;
    }
    Ok(())
}

/// The Postgres twin of [`blank_released_refusals_sqlite`]. The bootstrap calls
/// it, and the bootstrap's own stamp keeps it from running on every open.
///
/// # Errors
/// Storage failures.
pub(crate) fn blank_released_refusals_pg(client: &mut postgres::Client) -> Result<(), AmError> {
    client
        .batch_execute(BLANK_RELEASED_REFUSALS)
        .am("released refusals blank")
}

#[cfg(test)]
#[path = "refused_push_tests.rs"]
mod refused_push_tests;
