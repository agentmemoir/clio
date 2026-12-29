// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for SQLite triple read, end, and item invalidation.
//!
//! ## Owns
//! - `get_triple` / `query_triples` / `triple_end` / `invalidate_item` on SQLite
//! - Surfacing the carrier item's sealed `context` onto triple reads
//!
//! ## Does not own
//! - Atomic supersede writes (see `sqlite_triple`)
//! - Triple-trajectory history reads (see `sqlite_history_triple`)
//!
//! ## Boundary
//!
//! Changes to SQLite triple read/end SQL should normally require changes here.

use crate::item_persist::open_context;
use crate::migrate::{
    IntoAmError, began_after_close, close_stamp, closed_valid_until, has_readable_end, now_iso,
    refuse_close_before_start,
};
use crate::send_queue_sqlite::hold_close;
use crate::sqlite::SqliteStore;
use crate::sqlite_triple_invalidate::invalidate_item_tx;
use crate::subject_slot::begin_subject_write;
use crate::triple_map::held_close::{HeldClose, StoredEdge};
use crate::triple_map::{already_ended, filter_triples, map_triple_row, query_where_clause};
use clio_types::{AmError, ErrorCode, PeerClose, TripleEndOutcome, TripleQuery, TripleRecord};
use rusqlite::{OptionalExtension, params, params_from_iter};

/// A row of [`END_CANDIDATES`], in its column order.
type EndCandidate = (
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// The open edges of a fact, and for a peer's close those that may show it is
/// held.
const END_CANDIDATES: &str =
    "SELECT id, object_ciphertext, tx_from, valid_from, valid_until, tx_until,
            json_extract(peer_close, '$.mutation') AS ended_by
     FROM triples
     WHERE bank_id = ?1 AND subject = ?2 AND predicate = ?3
       AND (tx_until IS NULL OR id IN (SELECT value FROM json_each(?4))
            OR tx_until IN (SELECT value FROM json_each(?5))
            OR valid_until IN (SELECT value FROM json_each(?5)) OR ended_by = ?6)";

impl SqliteStore {
    pub(crate) fn get_triple_impl(
        &self,
        bank_id: &str,
        edge_id: &str,
    ) -> Result<Option<TripleRecord>, AmError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                        t.epistemic_kind, t.source_type, t.confidence, t.valid_from,
                        t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                        t.created_at, t.updated_at, i.content_ciphertext
                 FROM triples t LEFT JOIN items i ON i.id = t.item_id
                 WHERE t.id = ?1 AND t.bank_id = ?2",
                params![edge_id, bank_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<f64>>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ))
                },
            )
            .optional()
            .am("triples get")?
            .map(|t| {
                let mut rec = map_triple_row(
                    t.0.clone(),
                    t.1,
                    t.2.clone(),
                    t.3,
                    t.4,
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &t.0,
                        t.5.as_deref(),
                    )?,
                    t.6,
                    t.7,
                    t.8,
                    t.9,
                    t.10,
                    t.11,
                    t.12,
                    t.13,
                    t.14,
                    t.15,
                    t.16,
                )?;
                rec.context = open_context(self.kms().as_ref(), &t.2, t.17.as_deref())?;
                Ok(rec)
            })
            .transpose()
        })
    }

    pub(crate) fn query_triples_impl(
        &self,
        query: &TripleQuery,
    ) -> Result<Vec<TripleRecord>, AmError> {
        query.validate()?;
        let rows = self.with_conn(|conn| {
            let (where_sql, values) = query_where_clause(query, |i| format!("?{i}"));
            let sql = format!(
                "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                        t.epistemic_kind, t.source_type, t.confidence, t.valid_from,
                        t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                        t.created_at, t.updated_at, i.content_ciphertext
                 FROM triples t LEFT JOIN items i ON i.id = t.item_id
                 WHERE {where_sql}"
            );
            let mut stmt = conn.prepare(&sql).am("triples query prepare")?;
            let mapped = stmt
                .query_map(params_from_iter(values), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<f64>>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ))
                })
                .am("triples query")?;
            let mut out = Vec::new();
            for row in mapped {
                let t = row.am("triples row")?;
                let mut rec = map_triple_row(
                    t.0.clone(),
                    t.1,
                    t.2.clone(),
                    t.3,
                    t.4,
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &t.0,
                        t.5.as_deref(),
                    )?,
                    t.6,
                    t.7,
                    t.8,
                    t.9,
                    t.10,
                    t.11,
                    t.12,
                    t.13,
                    t.14,
                    t.15,
                    t.16,
                )?;
                rec.context = open_context(self.kms().as_ref(), &t.2, t.17.as_deref())?;
                out.push(rec);
            }
            Ok(out)
        })?;
        Ok(filter_triples(rows, query))
    }

    pub(crate) fn list_triples_impl(&self, bank_id: &str) -> Result<Vec<TripleRecord>, AmError> {
        if bank_id.is_empty() {
            return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
        }
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                            t.epistemic_kind, t.source_type, t.confidence, t.valid_from,
                            t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                            t.created_at, t.updated_at, i.content_ciphertext
                     FROM triples t LEFT JOIN items i ON i.id = t.item_id
                     WHERE t.bank_id = ?1
                     ORDER BY t.tx_from ASC, t.id ASC",
                )
                .am("triples list prepare")?;
            let mapped = stmt
                .query_map(params![bank_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<f64>>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ))
                })
                .am("triples list")?;
            let mut out = Vec::new();
            for row in mapped {
                let t = row.am("triples row")?;
                let mut rec = map_triple_row(
                    t.0.clone(),
                    t.1,
                    t.2.clone(),
                    t.3,
                    t.4,
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &t.0,
                        t.5.as_deref(),
                    )?,
                    t.6,
                    t.7,
                    t.8,
                    t.9,
                    t.10,
                    t.11,
                    t.12,
                    t.13,
                    t.14,
                    t.15,
                    t.16,
                )?;
                rec.context = open_context(self.kms().as_ref(), &t.2, t.17.as_deref())?;
                out.push(rec);
            }
            Ok(out)
        })
    }

    /// End the open edges of a fact. A `peer` close leaves out a row of a later
    /// period ([`began_after_close`]), which refuses a local call, and changes
    /// nothing where it is already held (`sync_closes`, [`HeldClose`]).
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn triple_end_impl(
        &self,
        bank_id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
        valid_until: &str,
        tx_until: &str,
        peer: Option<&PeerClose<'_>>,
    ) -> Result<TripleEndOutcome, AmError> {
        if bank_id.is_empty() || subject.is_empty() || predicate.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "bank_id, subject, and predicate are required",
            ));
        }
        if valid_until.is_empty() || tx_until.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "valid_until and tx_until are required",
            ));
        }
        let ts = now_iso();
        // Kept on each edge the close ends, so that edge's own close names it.
        let origin = peer.map(crate::send_queue::peer_close_column);
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "triple_end begin")?;
            if let Some(close) = peer
                && !hold_close(&tx, bank_id, close.first_mutation())?
            {
                return Ok(already_ended());
            }
            let held = peer.map(HeldClose::of);
            let list = |names: &[String]| serde_json::json!(names).to_string();
            let edges = held.as_ref().map(|close| list(&close.edges));
            let times = held.as_ref().map(|close| list(&close.times));
            let first = held.as_ref().map(|close| &close.first);
            let mut stmt = tx.prepare(END_CANDIDATES).am("triple_end select")?;
            let rows = stmt
                .query_map(
                    params![bank_id, subject, predicate, edges, times, first],
                    |r| EndCandidate::try_from(r),
                )
                .am("triple_end query")?;
            let mut closed = Vec::new();
            for row in rows {
                let (id, cipher, tx_from, valid_from, open_until, ended_at, ended_by) =
                    row.am("triple_end row")?;
                // The asserted value is sealed, so an `object` filter
                // is applied here after opening each candidate row's value
                // rather than in SQL.
                if let Some(wanted) = object
                    && crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &id,
                        cipher.as_deref(),
                    )? != wanted
                {
                    continue;
                }
                let stored = StoredEdge {
                    id: &id,
                    tx_from: &tx_from,
                    valid_until: open_until.as_deref(),
                    tx_until: ended_at.as_deref(),
                    ended_by: ended_by.as_deref(),
                };
                if held
                    .as_ref()
                    .is_some_and(|close| close.is_shown_by(&stored))
                {
                    closed.clear();
                    break;
                }
                if ended_at.is_some()
                    || peer.is_some()
                        && began_after_close(
                            &valid_from,
                            open_until.as_deref(),
                            &tx_from,
                            valid_until,
                            tx_until,
                        )
                {
                    continue;
                }
                if !has_readable_end(open_until.as_deref()) {
                    refuse_close_before_start(&id, &valid_from, valid_until)?;
                }
                let end = closed_valid_until(&valid_from, open_until.as_deref(), valid_until);
                closed.push((id, tx_from, end.to_owned()));
            }
            drop(stmt);
            if closed.is_empty() {
                tx.commit().am("triple_end noop commit")?;
                return Ok(already_ended());
            }
            for (id, tx_from, end) in &closed {
                tx.execute(
                    "UPDATE triples
                     SET valid_until = ?1, tx_until = ?2, updated_at = ?3, peer_close = ?4
                     WHERE id = ?5 AND bank_id = ?6",
                    params![end, close_stamp(tx_from, tx_until), ts, origin, id, bank_id],
                )
                .am("triple_end close")?;
                crate::send_queue_sqlite::queue_if_passed(&tx, bank_id, "triple", id, "")?;
            }
            tx.commit().am("triple_end commit")?;
            Ok(TripleEndOutcome {
                closed_ids: closed.into_iter().map(|(id, ..)| id).collect(),
                already_ended: false,
                replacement_id: None,
            })
        })
    }

    pub(crate) fn invalidate_item_impl(
        &self,
        bank_id: &str,
        item_id: &str,
        valid_until: &str,
        tx_until: &str,
        replacement_id: Option<&str>,
        actor: &str,
    ) -> Result<TripleEndOutcome, AmError> {
        if bank_id.is_empty() || item_id.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "bank_id and item_id are required",
            ));
        }
        if actor.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "actor is required on invalidate writes",
            ));
        }
        if self.get_triple_impl(bank_id, item_id)?.is_some() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "id refers to an SPO triple edge; use triple_end instead of invalidate",
            ));
        }
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "invalidate begin")?;
            let outcome = invalidate_item_tx(
                &tx,
                bank_id,
                item_id,
                valid_until,
                tx_until,
                replacement_id,
                actor,
            )?;
            tx.commit().am("invalidate commit")?;
            Ok(outcome)
        })
    }
}

#[cfg(test)]
#[path = "sqlite_triple_read_tests.rs"]
mod sqlite_triple_read_tests;

#[cfg(test)]
#[path = "sqlite_triple_read_query_tests.rs"]
mod sqlite_triple_read_query_tests;
