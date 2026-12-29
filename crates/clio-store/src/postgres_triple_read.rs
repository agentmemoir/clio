// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for Postgres triple read, end, and item invalidation.
//!
//! ## Owns
//! - `get_triple` / `query_triples` / `triple_end` / `invalidate_item` on Postgres
//! - Surfacing the carrier item's sealed `context` onto triple reads
//!
//! ## Does not own
//! - Atomic supersede writes (see `postgres_triple`)
//! - Triple-trajectory history reads (see `postgres_history_read`)
//!
//! ## Boundary
//!
//! Changes to Postgres triple read/end SQL should normally require changes here.

use crate::item_persist::open_context;
use crate::migrate::{
    IntoAmError, began_after_close, canonical_stamp, close_stamp, closed_valid_until,
    has_readable_end, now_iso, refuse_close_before_start,
};
use crate::postgres::PostgresStore;
use crate::send_queue_postgres::hold_close;
use crate::triple_map::held_close::{HeldClose, StoredEdge};
use crate::triple_map::{already_ended, filter_triples, map_triple_row, query_where_clause};
use clio_types::{AmError, ErrorCode, PeerClose, TripleEndOutcome, TripleQuery, TripleRecord};
use postgres::types::ToSql;

impl PostgresStore {
    pub(crate) fn get_triple_impl(
        &self,
        bank_id: &str,
        edge_id: &str,
    ) -> Result<Option<TripleRecord>, AmError> {
        self.with_client(|client| {
            let row = client
                .query_opt(
                    "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                            t.epistemic_kind, t.source_type, t.confidence::float8, t.valid_from,
                            t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                            t.created_at, t.updated_at, i.content_ciphertext
                     FROM triples t LEFT JOIN items i ON i.id = t.item_id
                     WHERE t.id = $1 AND t.bank_id = $2",
                    &[&edge_id, &bank_id],
                )
                .am("triples get")?;
            row.map(|r| {
                let edge_id: String = r.get(0);
                let item_id: String = r.get(2);
                let mut rec = map_triple_row(
                    edge_id.clone(),
                    r.get(1),
                    item_id.clone(),
                    r.get(3),
                    r.get(4),
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &edge_id,
                        r.get::<_, Option<String>>(5).as_deref(),
                    )?,
                    r.get(6),
                    r.get(7),
                    r.get(8),
                    r.get(9),
                    r.get(10),
                    r.get(11),
                    r.get(12),
                    r.get(13),
                    r.get(14),
                    r.get(15),
                    r.get(16),
                )?;
                let cipher: Option<String> = r.get(17);
                rec.context = open_context(self.kms().as_ref(), &item_id, cipher.as_deref())?;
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
        let rows = self.with_client(|client| {
            let (where_sql, values) = query_where_clause(query, |i| format!("${i}"));
            let sql = format!(
                "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                        t.epistemic_kind, t.source_type, t.confidence::float8, t.valid_from,
                        t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                        t.created_at, t.updated_at, i.content_ciphertext
                 FROM triples t LEFT JOIN items i ON i.id = t.item_id
                 WHERE {where_sql}"
            );
            let bind: Vec<&(dyn ToSql + Sync)> =
                values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            let rows = client.query(sql.as_str(), &bind).am("triples query")?;
            let mut out = Vec::new();
            for r in rows {
                let edge_id: String = r.get(0);
                let item_id: String = r.get(2);
                let mut rec = map_triple_row(
                    edge_id.clone(),
                    r.get(1),
                    item_id.clone(),
                    r.get(3),
                    r.get(4),
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &edge_id,
                        r.get::<_, Option<String>>(5).as_deref(),
                    )?,
                    r.get(6),
                    r.get(7),
                    r.get(8),
                    r.get(9),
                    r.get(10),
                    r.get(11),
                    r.get(12),
                    r.get(13),
                    r.get(14),
                    r.get(15),
                    r.get(16),
                )?;
                let cipher: Option<String> = r.get(17);
                rec.context = open_context(self.kms().as_ref(), &item_id, cipher.as_deref())?;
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
        self.with_client(|client| {
            let rows = client
                .query(
                    "SELECT t.id, t.bank_id, t.item_id, t.subject, t.predicate, t.object_ciphertext,
                            t.epistemic_kind, t.source_type, t.confidence::float8, t.valid_from,
                            t.valid_until, t.tx_from, t.tx_until, t.snapshot_ref, t.gist_ref,
                            t.created_at, t.updated_at, i.content_ciphertext
                     FROM triples t LEFT JOIN items i ON i.id = t.item_id
                     WHERE t.bank_id = $1
                     ORDER BY t.tx_from ASC, t.id ASC",
                    &[&bank_id],
                )
                .am("triples list")?;
            let mut out = Vec::new();
            for r in rows {
                let edge_id: String = r.get(0);
                let item_id: String = r.get(2);
                let mut rec = map_triple_row(
                    edge_id.clone(),
                    r.get(1),
                    item_id.clone(),
                    r.get(3),
                    r.get(4),
                    crate::triple_cipher::open_optional_object(
                        self.kms().as_ref(),
                        &edge_id,
                        r.get::<_, Option<String>>(5).as_deref(),
                    )?,
                    r.get(6),
                    r.get(7),
                    r.get(8),
                    r.get(9),
                    r.get(10),
                    r.get(11),
                    r.get(12),
                    r.get(13),
                    r.get(14),
                    r.get(15),
                    r.get(16),
                )?;
                let cipher: Option<String> = r.get(17);
                rec.context = open_context(self.kms().as_ref(), &item_id, cipher.as_deref())?;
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
        // The open edges, and for a peer's close those that may show it is held.
        let held = peer.map(HeldClose::of);
        let edges = held.as_ref().map(|close| &close.edges);
        let times = held.as_ref().map(|close| &close.times);
        let first = held.as_ref().map(|close| &close.first);
        // Kept on each edge the close ends, so that edge's own close names it.
        let origin = peer.map(crate::send_queue::peer_close_column);
        self.with_client(|client| {
            let mut tx = client.transaction().am("triple_end begin")?;
            if let Some(close) = peer
                && !hold_close(&mut tx, bank_id, close.first_mutation())?
            {
                return Ok(already_ended());
            }
            let rows = tx
                .query(
                    "SELECT id, object_ciphertext, tx_from, valid_from, valid_until, tx_until,
                            peer_close::json ->> 'mutation' AS ended_by
                     FROM triples
                     WHERE bank_id = $1 AND subject = $2 AND predicate = $3
                       AND (tx_until IS NULL OR id = ANY($4)
                            OR tx_until = ANY($5) OR valid_until = ANY($5)
                            OR peer_close::json ->> 'mutation' = $6)
                     FOR UPDATE",
                    &[&bank_id, &subject, &predicate, &edges, &times, &first],
                )
                .am("triple_end query")?;
            let mut closed = Vec::new();
            for r in rows {
                let id: String = r.get(0);
                let cipher: Option<String> = r.get(1);
                let tx_from: String = r.get(2);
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
                let stored: Option<String> = r.get(4);
                let edge = StoredEdge {
                    id: &id,
                    tx_from: &tx_from,
                    valid_until: stored.as_deref(),
                    tx_until: r.get(5),
                    ended_by: r.get(6),
                };
                if held.as_ref().is_some_and(|close| close.is_shown_by(&edge)) {
                    closed.clear();
                    break;
                }
                if edge.tx_until.is_some()
                    || peer.is_some()
                        && began_after_close(
                            r.get(3),
                            stored.as_deref(),
                            &tx_from,
                            valid_until,
                            tx_until,
                        )
                {
                    continue;
                }
                if !has_readable_end(stored.as_deref()) {
                    refuse_close_before_start(&id, r.get(3), valid_until)?;
                }
                let end = closed_valid_until(r.get(3), stored.as_deref(), valid_until);
                closed.push((id, tx_from, end.to_owned()));
            }
            if closed.is_empty() {
                tx.commit().am("triple_end noop commit")?;
                return Ok(already_ended());
            }
            for (id, tx_from, end) in &closed {
                let tx_until = close_stamp(tx_from, tx_until);
                tx.execute(
                    "UPDATE triples
                     SET valid_until = $1, tx_until = $2, updated_at = $3, peer_close = $4
                     WHERE id = $5 AND bank_id = $6",
                    &[end, &tx_until, &ts, &origin, id, &bank_id],
                )
                .am("triple_end close")?;
                crate::send_queue_postgres::queue_if_passed(&mut tx, bank_id, "triple", id, "")?;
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
        self.with_client(|client| {
            let mut tx = client.transaction().am("invalidate begin")?;
            let outcome = invalidate_item_tx(
                &mut tx,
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

/// Transaction-scoped item invalidate (close both axes + audit row).
pub(crate) fn invalidate_item_tx(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_id: &str,
    valid_until: &str,
    tx_until: &str,
    replacement_id: Option<&str>,
    actor: &str,
) -> Result<TripleEndOutcome, AmError> {
    let ts = now_iso();
    let row = tx
        .query_opt(
            "SELECT valid_until, tx_until, category, epistemic_kind, tx_from, valid_from
             FROM items WHERE id = $1 AND bank_id = $2 FOR UPDATE",
            &[&item_id, &bank_id],
        )
        .am("invalidate item lookup")?;
    let Some(r) = row else {
        return Err(AmError::new(
            ErrorCode::ItemNotFound,
            format!("item `{item_id}` not found in bank"),
        ));
    };
    let vu: Option<String> = r.get(0);
    let tu: Option<String> = r.get(1);
    let category: Option<String> = r.get(2);
    let epistemic_kind: String = r.get(3);
    let row_tx_from: String = r.get(4);
    if vu.is_some() && tu.is_some() {
        return Ok(TripleEndOutcome {
            closed_ids: vec![item_id.to_owned()],
            already_ended: true,
            replacement_id: replacement_id.map(str::to_owned),
        });
    }
    refuse_close_before_start(item_id, r.get(5), valid_until)?;
    let end = closed_valid_until(r.get(5), vu.as_deref(), valid_until);
    let tx_until = canonical_stamp(tx_until).unwrap_or_else(|| tx_until.to_owned());
    let tx_close = close_stamp(&row_tx_from, &tx_until);
    let n = tx
        .execute(
            "UPDATE items SET valid_until = $1, tx_until = $2, superseded_by_id = $3,
                    updated_at = $4
             WHERE id = $5 AND bank_id = $6",
            &[&end, &tx_close, &replacement_id, &ts, &item_id, &bank_id],
        )
        .am("invalidate item close")?;
    if n == 0 {
        return Err(AmError::new(
            ErrorCode::Internal,
            "invalidate update matched zero rows",
        ));
    }
    // Telemetry inside the same transaction as the mutation.
    let detail = serde_json::json!({ "replacement_id": replacement_id }).to_string();
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, category, epistemic_kind,
            confidence, admission_score, actor, detail_json, created_at
         ) VALUES ($1, $2, 'invalidate', $3, $4, $5, NULL, NULL, $6, $7, $8)",
        &[
            &format!("audit-invalid-{item_id}-{ts}"),
            &bank_id,
            &item_id,
            &category,
            &epistemic_kind,
            &actor,
            &detail,
            &ts,
        ],
    )
    .am("invalidate audit insert")?;
    crate::send_queue_postgres::queue_if_passed(tx, bank_id, "item", item_id, actor)?;
    Ok(TripleEndOutcome {
        closed_ids: vec![item_id.to_owned()],
        already_ended: false,
        replacement_id: replacement_id.map(str::to_owned),
    })
}

#[cfg(test)]
#[path = "postgres_triple_read_tests.rs"]
mod postgres_triple_read_tests;

#[cfg(test)]
#[path = "postgres_triple_read_query_tests.rs"]
mod postgres_triple_read_query_tests;

#[cfg(test)]
#[path = "postgres_triple_invalidate_tests.rs"]
mod postgres_triple_invalidate_tests;
