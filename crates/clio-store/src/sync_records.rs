// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for extracted SQLite sync SQL bodies behind the
//! `SyncStore` impl: the per-bank journal append
//! transaction and the watermark change feeds for items, association edges,
//! and triples. The context-bearing persona/belief feeds live in the sibling
//! `sync_records_persona` module and are re-exported here.
//!
//! ## Owns
//! - SQLite SQL bodies for the item/assoc/triple change feeds and journal append
//!
//! ## Does not own
//! - The `SyncStore` impl block (see `sqlite_sync`)
//! - Persona/belief feed SQL (see `sync_records_persona`)
//! - Persona/belief repository SQL (`sqlite_persona`, `sqlite_belief`)
//! - Apply semantics (see `clio-sync`)
//!
//! ## Boundary
//!
//! Changes to SQLite sync feed SQL should normally require changes here.
//! Changes to apply or conflict semantics should not require changes here.
//!
//! Keep this module focused on the SQLite sync feed surface.

use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::sync_store_rows::split_push_watermark;
use clio_types::AmError;
use rusqlite::params;

#[path = "sync_records_persona.rs"]
pub(crate) mod persona;

pub(crate) use persona::{
    feed_beliefs_sqlite, feed_persona_prefs_sqlite, feed_persona_stable_sqlite,
};

/// The one stamp the item feed selects, orders and resumes by: the latest of the
/// row's change and transaction stamps, a NULL counting as none. A close can end
/// after the row changed, and an invalidate of an earlier build recorded the
/// change in epoch millis, which sorts before ISO text. A `CASE`, which both
/// backends read alike and which costs far less per row than an aggregate subquery.
macro_rules! item_stamp {
    () => {
        "CASE WHEN tx_until >= COALESCE(updated_at, created_at) AND tx_until >= tx_from \
         AND tx_until >= COALESCE(discarded_at, '') THEN tx_until \
         WHEN tx_from >= COALESCE(updated_at, created_at) \
         AND tx_from >= COALESCE(discarded_at, '') THEN tx_from \
         WHEN discarded_at >= COALESCE(updated_at, created_at) THEN discarded_at \
         ELSE COALESCE(updated_at, created_at) END"
    };
}
pub(crate) use item_stamp;

/// What the push settlement compares to tell a changed item from a sent one: the
/// stamps a write moves, and the sealed content, which each write of it seals anew.
/// The feed stamp cannot do that, because a write can leave it where it was, for
/// example a discard of an item that ends later.
macro_rules! item_mark {
    () => {
        "COALESCE(updated_at, '') || '|' || tx_from || '|' || COALESCE(tx_until, '') || '|' \
         || COALESCE(discarded_at, '') || '|' || COALESCE(content_ciphertext, '')"
    };
}
pub(crate) use item_mark;

/// Change-feed SQL: items moved past a watermark, for both backends (SQLite `?N`
/// placeholders; the Postgres body numbers them `$N`).
/// Task/failure carrier items are excluded: their carrier rows travel with the
/// structured `task`/`failure` mutations (which carry the item AND the record),
/// so a generic item upsert would collide with the carrier insert. An item an
/// erasure emptied is excluded too: its row stays, with no content to send, and
/// a read of it fails. The key row of the bank and subject decides that, and
/// the shared one without it. `since` binds as a compound `(stamp, entity)` pair:
/// rows resume strictly after `(stamp, entity_id)` in the `ORDER BY stamp, id` order, with the
/// epoch-millis sentinel guard unchanged. In every feed, an empty stamp selects the one
/// record with that id (`send_queue::one_record_body`). The same statement reads the
/// mark of each row of the page, so no write comes between the row and its mark.
pub(crate) const FEED_ITEMS_SQL: &str = concat!(
    "SELECT id, tx_from, tx_until, discarded_at, stamp, (SELECT ",
    item_mark!(),
    " FROM items AS own WHERE own.id = page.id) \
  FROM (SELECT id, tx_from, tx_until, discarded_at, ",
    item_stamp!(),
    " AS stamp FROM items WHERE bank_id = ?1 \
  AND COALESCE(episodic_type, '') NOT IN ('task', 'failure') \
  AND content_ciphertext IS NOT NULL AND NOT COALESCE(\
  (SELECT k.shredded_at IS NOT NULL FROM subject_bank_keys k \
  WHERE k.bank_id = items.bank_id AND k.subject_id = items.subject_id), \
  (SELECT k.shredded_at IS NOT NULL FROM subject_keys k \
  WHERE k.subject_id = items.subject_id), FALSE) AND (?2 <> '' OR ?3 IN ('', id)) \
  AND (?2 = '1970-01-01T00:00:00Z' OR ",
    item_stamp!(),
    " > ?2 OR (",
    item_stamp!(),
    " = ?2 AND id > ?3)) ORDER BY stamp, id LIMIT ?4) AS page ORDER BY stamp, id"
);

/// Change-feed SQL: association edges updated past a watermark (compound
/// `(last_updated_at, id)` resume).
pub(crate) const FEED_ASSOC_SQL: &str = "SELECT id, last_updated_at FROM assoc_edges \
  WHERE bank_id = ?1 AND (?2 <> '' OR ?3 IN ('', id)) \
  AND (?2 = '1970-01-01T00:00:00Z' OR last_updated_at > ?2 \
  OR (last_updated_at = ?2 AND id > ?3)) \
  ORDER BY last_updated_at, id LIMIT ?4";

/// Change-feed SQL: closed triples past a watermark. The resume key is the row's
/// close stamp (`COALESCE(tx_until, valid_until, '')`), the same stamp the
/// packaged invalidate mutation carries. No other stamp is compared with the
/// watermark: a valid end can lie after every later close.
pub(crate) const FEED_TRIPLES_SQL: &str = "SELECT id, COALESCE(tx_until, valid_until, '') \
  FROM triples WHERE bank_id = ?1 AND (?2 <> '' OR ?3 IN ('', id)) \
  AND COALESCE(tx_until, valid_until, '') <> '' \
  AND (?2 = '1970-01-01T00:00:00Z' OR COALESCE(tx_until, valid_until, '') > ?2 \
  OR (COALESCE(tx_until, valid_until, '') = ?2 AND id > ?3)) \
  ORDER BY COALESCE(tx_until, valid_until, ''), id LIMIT ?4";

/// SQLite body of `SyncStore::feed_items`.
pub(crate) fn feed_items_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    since: &str,
    limit: usize,
) -> Result<Vec<crate::sync_store::SyncFeedRow>, AmError> {
    let (since_stamp, since_entity) = split_push_watermark(since);
    store.with_conn(|conn| {
        let mut stmt = conn.prepare(FEED_ITEMS_SQL).am("sync feed items prepare")?;
        let mapped = stmt
            .query_map(
                params![bank_id, since_stamp, since_entity, limit as i64],
                |r| {
                    Ok(crate::sqlite_sync_rows::feed_item_row(
                        r.get::<_, String>(0)?.as_str(),
                        r.get::<_, String>(1)?.as_str(),
                        r.get::<_, Option<String>>(2)?.as_deref(),
                        r.get::<_, Option<String>>(3)?.as_deref(),
                        r.get::<_, String>(4)?.as_str(),
                        r.get(5)?,
                    ))
                },
            )
            .am("sync feed items query")?
            .collect::<Result<Vec<_>, _>>()
            .am("sync feed items map")?;
        Ok(mapped)
    })
}

/// SQLite body of `SyncStore::feed_assoc`.
pub(crate) fn feed_assoc_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    since: &str,
    limit: usize,
) -> Result<Vec<crate::sync_store::SyncFeedRow>, AmError> {
    let (since_stamp, since_entity) = split_push_watermark(since);
    store.with_conn(|conn| {
        let mut stmt = conn.prepare(FEED_ASSOC_SQL).am("sync feed assoc prepare")?;
        let mapped = stmt
            .query_map(
                params![bank_id, since_stamp, since_entity, limit as i64],
                |r| {
                    let id: String = r.get(0)?;
                    let stamp: String = r.get(1)?;
                    Ok(crate::sync_store::SyncFeedRow {
                        entity_kind: "assoc_edge".into(),
                        entity_id: id,
                        op: "upsert".into(),
                        change_mark: stamp.clone(),
                        transaction_time: stamp,
                    })
                },
            )
            .am("sync feed assoc query")?
            .collect::<Result<Vec<_>, _>>()
            .am("sync feed assoc map")?;
        Ok(mapped)
    })
}

/// SQLite body of `SyncStore::feed_triples`.
pub(crate) fn feed_triples_sqlite(
    store: &SqliteStore,
    bank_id: &str,
    since: &str,
    limit: usize,
) -> Result<Vec<crate::sync_store::SyncFeedRow>, AmError> {
    let (since_stamp, since_entity) = split_push_watermark(since);
    store.with_conn(|conn| {
        let mut stmt = conn
            .prepare(FEED_TRIPLES_SQL)
            .am("sync feed triples prepare")?;
        let mapped = stmt
            .query_map(
                params![bank_id, since_stamp, since_entity, limit as i64],
                |r| {
                    let id: String = r.get(0)?;
                    let close: String = r.get(1)?;
                    Ok(crate::sync_store::SyncFeedRow {
                        entity_kind: "triple".into(),
                        entity_id: id,
                        op: "invalidate".into(),
                        change_mark: close.clone(),
                        transaction_time: close,
                    })
                },
            )
            .am("sync feed triples query")?
            .collect::<Result<Vec<_>, _>>()
            .am("sync feed triples map")?;
        Ok(mapped)
    })
}

/// SQLite body of `SyncStore::journal_append` (idempotent per-bank append), and with
/// `unnamed` of `CopyOwnerStore::journal_append_unnamed`.
pub(crate) fn journal_append_sqlite(
    store: &SqliteStore,
    row: &crate::sync_store::SyncJournalRow,
    unnamed: bool,
) -> Result<crate::sync_store::JournalAppendOutcome, AmError> {
    use crate::copy_owner::encoded;
    use crate::late_copy::{LateCopy, recheck_sqlite};
    use crate::sync_store::JournalAppendOutcome;
    use rusqlite::OptionalExtension;
    store.with_conn(|conn| {
        let tx = crate::subject_slot::begin_subject_write(conn, "sync journal begin")?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT seq FROM sync_mutations WHERE bank_id = ?1 AND sync_mutation_id = ?2",
                params![row.bank_id, row.sync_mutation_id],
                |r| r.get(0),
            )
            .optional()
            .am("sync journal dedupe probe")?;
        if let Some(seq) = existing {
            tx.commit().am("sync journal commit (no-op)")?;
            return Ok(JournalAppendOutcome {
                seq,
                inserted: false,
            });
        }
        let seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM sync_mutations WHERE bank_id = ?1",
                params![row.bank_id],
                |r| r.get(0),
            )
            .am("sync journal next seq")?;
        let encrypted: i64 = i64::from(row.client_encrypted);
        tx.execute(
            "INSERT INTO sync_mutations (bank_id, seq, sync_mutation_id, entity_kind, \
             entity_id, op, transaction_time, device_id, content_hash, content_sealed, \
             encrypted, admission_receipt, created_at, copy_owner) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                row.bank_id,
                seq,
                row.sync_mutation_id,
                row.entity_kind,
                row.entity_id,
                row.op,
                row.transaction_time,
                row.device_id,
                row.content_hash,
                row.content_sealed,
                encrypted,
                row.admission_receipt,
                row.created_at,
                encoded(row.copy_owner.as_ref(), store.kms().as_ref())?,
            ],
        )
        .am("sync journal insert")?;
        let kms = store.kms().as_ref();
        recheck_sqlite(&tx, kms, &LateCopy::journal(row, unnamed, kms)?)?;
        tx.commit().am("sync journal commit")?;
        Ok(JournalAppendOutcome {
            seq,
            inserted: true,
        })
    })
}

#[cfg(test)]
#[path = "sync_records_tests.rs"]
mod sync_records_tests;
