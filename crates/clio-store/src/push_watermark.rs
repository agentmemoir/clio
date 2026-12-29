// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the push-watermark token: the opaque text a
//! client's per-kind push cursor is stored as.
//!
//! ## Owns
//! - Encoding and decoding the token (body + checksum)
//! - The same token without the entity id its body names
//! - The token a cursor keeps in a store that records an erasure, and its write
//!
//! ## Does not own
//! - The body's `(stamp, entity_id)` split (`sync_store_rows`)
//! - When a cursor advances (`clio-sync`)
//! - The server's own `push` and `pull` cursors (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to the token text should normally require changes here. Changes to
//! the change feeds should not.

use crate::copy_owner::RECORDS_ERASURE;
use crate::erase_hash::sha256_hex;
use crate::late_copy::lock_unnamed_copies;
use crate::migrate::IntoAmError;
use crate::sync_store_rows::{WM_ENTITY_SEP, split_push_watermark};
use base64::Engine;
use clio_types::{AmError, ErrorCode};

/// The cursor labels that hold a push watermark start with this. The kind of the feed
/// follows.
pub const PUSH_WATERMARK_LABEL: &str = "push_wm:";

/// Opaque watermark token codec for the client-side push change feed.
/// The watermark is a local timestamp, not a peer-issued cursor; clients own it.
pub fn encode_watermark(bank: &str, stamp: &str) -> String {
    let text = format!("wm:{stamp}:{}", checksum_str(bank, stamp));
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes())
}

/// Decode an opaque watermark token into its timestamp.
///
/// # Errors
/// Malformed token or checksum mismatch.
pub fn decode_watermark(bank: &str, token: &str) -> Result<String, AmError> {
    if token.is_empty() {
        return Ok("1970-01-01T00:00:00Z".to_owned());
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let text = String::from_utf8(raw)
        .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let body = text
        .strip_prefix("wm:")
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let (stamp, sum) = body
        .rsplit_once(':')
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    if !checksum_str_check(bank, stamp, sum) {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "watermark checksum mismatch",
        ));
    }
    Ok(stamp.to_owned())
}

fn checksum_str(bank: &str, stamp: &str) -> String {
    let digest = sha256_hex("am-sync-wm".as_bytes(), &format!("{bank}|{stamp}"));
    digest[..12].to_owned()
}

fn checksum_str_check(bank: &str, stamp: &str, sum: &str) -> bool {
    !stamp.is_empty() && checksum_str(bank, stamp) == sum
}

/// `token` with the stamp alone, or `None` when it names no entity or is not
/// a push watermark of `bank`.
///
/// The feed then selects every row of that stamp again, so no row is skipped,
/// and the peer already holds the ones it acknowledged.
pub(crate) fn without_entity(bank: &str, token: &str) -> Option<String> {
    let body = decode_watermark(bank, token).ok()?;
    let (stamp, entity) = split_push_watermark(&body);
    (!entity.is_empty()).then(|| encode_watermark(bank, &format!("{stamp}{WM_ENTITY_SEP}")))
}

/// A watermark that names the last row a push sent, which an erasure can have destroyed
/// since.
struct NamedRow {
    /// Whether the store records an erasure and bank `$1` does not store the row `$2`.
    lost: String,
    entity: String,
    stripped: String,
}

fn named_row(bank: &str, label: &str, token: &str) -> Option<NamedRow> {
    let kind = label.strip_prefix(PUSH_WATERMARK_LABEL)?;
    let stripped = without_entity(bank, token)?;
    let body = decode_watermark(bank, token).ok()?;
    let (table, id) = match kind {
        "item" => ("items", "id"),
        "assoc_edge" => ("assoc_edges", "id"),
        "triple" => ("triples", "id"),
        "persona_stable" => ("persona_stable_entries", "attr_key"),
        "persona_preference" => ("persona_preferences", "attr_key"),
        "belief" => ("beliefs", "id"),
        "task" => ("task_records", "id"),
        "failure" => ("failure_records", "id"),
        _ => return None,
    };
    Some(NamedRow {
        lost: format!(
            "SELECT ({RECORDS_ERASURE}) AND NOT EXISTS
               (SELECT 1 FROM {table} WHERE bank_id = $1 AND {id} = $2)"
        ),
        entity: split_push_watermark(&body).1,
        stripped,
    })
}

/// The token the cursor `label` of `bank` keeps: `token`, or its stamp alone when the row
/// it names can be one an erasure destroyed. The stamp of a stored row stays with its id,
/// so a page of rows that share a stamp is not sent twice.
///
/// # Errors
/// Storage failures.
fn kept_token_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank: &str,
    label: &str,
    token: &str,
) -> Result<String, AmError> {
    if let Some(row) = named_row(bank, label, token)
        && tx
            .query_row(&row.lost, [bank, &row.entity], |found| found.get(0))
            .am("watermark row read")?
    {
        return Ok(row.stripped);
    }
    Ok(token.to_owned())
}

/// The Postgres twin of [`kept_token_sqlite`]. An erasure waits for the transaction that
/// stores the token, or this read finds its mark.
///
/// # Errors
/// Storage failures.
fn kept_token_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank: &str,
    label: &str,
    token: &str,
) -> Result<String, AmError> {
    if let Some(row) = named_row(bank, label, token) {
        lock_unnamed_copies(tx)?;
        let found = tx
            .query_one(&row.lost, &[&bank, &row.entity])
            .am("watermark row read")?;
        if found.get(0) {
            return Ok(row.stripped);
        }
    }
    Ok(token.to_owned())
}

/// Store the cursor `peer_label` inside the transaction of its caller.
///
/// # Errors
/// Storage failures.
pub(crate) fn cursor_put_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    let token = kept_token_sqlite(tx, bank_id, peer_label, token)?;
    tx.execute(
        "INSERT INTO sync_cursors (bank_id, peer_id, cursor_token, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?4) \
         ON CONFLICT (bank_id, peer_id) DO UPDATE SET \
         cursor_token = excluded.cursor_token, updated_at = excluded.updated_at",
        rusqlite::params![bank_id, peer_label, token, crate::migrate::now_iso8601()],
    )
    .am("sync cursor set")?;
    Ok(())
}

/// The Postgres twin of [`cursor_put_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn cursor_put_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    peer_label: &str,
    token: &str,
) -> Result<(), AmError> {
    let now = crate::migrate::now_iso8601();
    let token = kept_token_postgres(tx, bank_id, peer_label, token)?;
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

#[cfg(test)]
#[path = "push_watermark_tests.rs"]
mod push_watermark_tests;
