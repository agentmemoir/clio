// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite body of the sync send
//! queue.
//!
//! ## Owns
//! - The write hook that queues a record a push has already passed
//! - The queue page, and the settlement of a push, for `SqliteStore`
//! - The removal of queued records an erasure destroyed
//!
//! ## Does not own
//! - Which records a feed selects (`send_queue`)
//! - The Postgres twin (`send_queue_postgres`)
//!
//! ## Boundary
//!
//! Changes to how SQLite stores the queue should normally require changes here.
//! Changes to which records belong in it should not.
//!
//! Keep this module focused on the SQLite send queue.

use crate::migrate::{IntoAmError, now_iso8601};
use crate::send_queue::{
    HOLD_CLOSE, PushSettlement, QueuedSend, SYNC_APPLY_ACTOR, SendQueueStore, drop_lost_records,
    feed_kind, position_labels, read_peer_close, stored_position, ticket, unsent,
};
use crate::sqlite::SqliteStore;
use crate::sync_store_rows::split_push_watermark;
use clio_types::{AmError, CloseOrigin};
use rusqlite::{OptionalExtension, Transaction, params};

/// Queue a written record when the feed of its kind no longer selects it. Call it in
/// the transaction of the write, after the row has its final stamps.
///
/// # Errors
/// Storage failures.
pub(crate) fn queue_if_passed(
    tx: &Transaction<'_>,
    bank_id: &str,
    kind: &str,
    record_id: &str,
    actor: &str,
) -> Result<(), AmError> {
    if actor == SYNC_APPLY_ACTOR {
        return Ok(());
    }
    let [own, shared] = position_labels(kind);
    let cursors = tx
        .prepare_cached(
            "SELECT peer_id, cursor_token FROM sync_cursors
             WHERE bank_id = ?1 AND peer_id IN (?2, ?3)",
        )
        .am("send queue position prepare")?
        .query_map([bank_id, &own, &shared], |r| Ok((r.get(0)?, r.get(1)?)))
        .am("send queue position query")?
        .collect::<Result<Vec<(String, String)>, _>>()
        .am("send queue position row")?;
    match stored_position(bank_id, kind, &cursors) {
        Some((stamp, id)) => queue_past(tx, bank_id, kind, record_id, &stamp, &id),
        None => Ok(()),
    }
}

/// Queue a written record whose change stamp the write did not move. No later read of
/// its feed can tell that it changed.
///
/// # Errors
/// Storage failures.
pub(crate) fn queue_unmoved(
    tx: &Transaction<'_>,
    bank_id: &str,
    kind: &str,
    record_id: &str,
    actor: &str,
) -> Result<(), AmError> {
    if actor == SYNC_APPLY_ACTOR {
        return Ok(());
    }
    queue_past(
        tx,
        bank_id,
        kind,
        record_id,
        crate::send_queue::FEED_END,
        "",
    )
}

fn queue_past(
    tx: &Transaction<'_>,
    bank_id: &str,
    kind: &str,
    record_id: &str,
    stamp: &str,
    id: &str,
) -> Result<(), AmError> {
    let Some(feed) = feed_kind(kind) else {
        return Ok(());
    };
    tx.prepare_cached(&feed.queue_if_passed())
        .am("send queue write prepare")?
        .execute(params![
            bank_id,
            kind,
            record_id,
            ticket(),
            now_iso8601(),
            stamp,
            id
        ])
        .am("send queue write")?;
    Ok(())
}

/// Remove the queued records the store no longer holds.
///
/// # Errors
/// Storage failures.
pub(crate) fn drop_lost(tx: &Transaction<'_>) -> Result<(), AmError> {
    for sql in drop_lost_records() {
        tx.execute(&sql, []).am("erase queued sends")?;
    }
    Ok(())
}

/// Record a close as held, and tell whether it was not held before.
///
/// # Errors
/// Storage failures.
pub(crate) fn hold_close(
    tx: &Transaction<'_>,
    bank_id: &str,
    mutation: &str,
) -> Result<bool, AmError> {
    let rows = tx.execute(HOLD_CLOSE, [bank_id, mutation]);
    Ok(rows.am("hold close")? > 0)
}

impl SendQueueStore for SqliteStore {
    fn send_queue_page(&self, bank_id: &str, limit: usize) -> Result<Vec<QueuedSend>, AmError> {
        self.with_conn(|conn| {
            conn.prepare(
                "SELECT entity_kind, entity_id, ticket FROM sync_send_queue WHERE bank_id = ?1
                 ORDER BY COALESCE(held_at, ''), queued_at, entity_kind, entity_id LIMIT ?2",
            )
            .am("send queue page prepare")?
            .query_map(
                params![bank_id, i64::try_from(limit).unwrap_or(i64::MAX)],
                |r| {
                    Ok(QueuedSend {
                        kind: r.get(0)?,
                        record_id: r.get(1)?,
                        ticket: r.get(2)?,
                    })
                },
            )
            .am("send queue page query")?
            .collect::<Result<Vec<_>, _>>()
            .am("send queue page row")
        })
    }

    fn send_queue_count(&self, bank_id: &str) -> Result<i64, AmError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM sync_send_queue WHERE bank_id = ?1",
                [bank_id],
                |r| r.get(0),
            )
            .am("send queue count")
        })
    }

    fn peer_close_origin(
        &self,
        bank_id: &str,
        triple_id: &str,
    ) -> Result<Option<CloseOrigin>, AmError> {
        let column = self.with_conn(|conn| {
            conn.query_row(
                "SELECT peer_close FROM triples WHERE bank_id = ?1 AND id = ?2",
                [bank_id, triple_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .am("peer close read")
        })?;
        read_peer_close(column.flatten())
    }

    fn hold_sent_closes(&self, bank_id: &str, mutations: &[&str]) -> Result<(), AmError> {
        self.with_conn(|conn| {
            let tx = crate::subject_slot::begin_subject_write(conn, "sent closes begin")?;
            for mutation in mutations {
                hold_close(&tx, bank_id, mutation)?;
            }
            tx.commit().am("sent closes commit")
        })
    }

    fn push_settle(&self, bank_id: &str, push: &PushSettlement<'_>) -> Result<(), AmError> {
        let Some(feed) = feed_kind(push.kind) else {
            return Ok(());
        };
        let now = now_iso8601();
        self.with_conn(|conn| {
            let tx = crate::subject_slot::begin_subject_write(conn, "push settle begin")?;
            for sent in &push.done {
                tx.execute(
                    "DELETE FROM sync_send_queue WHERE bank_id = ?1 AND entity_kind = ?2
                       AND entity_id = ?3 AND ticket = ?4",
                    [bank_id, push.kind, &sent.record_id, &sent.ticket],
                )
                .am("push settle done")?;
            }
            let store = |id: &str, held: Option<&str>| {
                tx.execute(
                    &feed.queue_stored(),
                    params![bank_id, push.kind, id, ticket(), now, held],
                )
                .am("push settle queue")
            };
            for (id, queued) in &push.held {
                if let Some(queued) = queued {
                    tx.execute(
                        "UPDATE sync_send_queue SET held_at = ?5 WHERE bank_id = ?1
                           AND entity_kind = ?2 AND entity_id = ?3 AND ticket = ?4",
                        [bank_id, push.kind, id, queued, &now],
                    )
                    .am("push settle held")?;
                } else {
                    store(id, Some(&now))?;
                }
            }
            if let Some((from, to)) = &push.advance {
                let (start, end) = (split_push_watermark(from), split_push_watermark(to));
                let passed = tx
                    .prepare(&feed.passed_by_move())
                    .am("push settle passed prepare")?
                    .query_map([bank_id, &start.0, &start.1, &end.0, &end.1], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .am("push settle passed query")?
                    .collect::<Result<Vec<_>, _>>()
                    .am("push settle passed row")?;
                for id in unsent(passed, push) {
                    store(&id, None)?;
                }
                let [label, _] = position_labels(push.kind);
                let token = crate::push_watermark::encode_watermark(bank_id, to);
                crate::push_watermark::cursor_put_sqlite(&tx, bank_id, &label, &token)?;
            }
            tx.commit().am("push settle commit")
        })
    }
}

#[cfg(test)]
#[path = "send_queue_sqlite_tests.rs"]
mod send_queue_sqlite_tests;
