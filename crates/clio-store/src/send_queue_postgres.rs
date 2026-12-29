// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres body of the sync send
//! queue.
//!
//! ## Owns
//! - The write hook that queues a record a push has already passed
//! - The queue page, and the settlement of a push, for `PostgresStore`
//! - The `push-position` advisory lock that orders the two
//! - The removal of queued records an erasure destroyed
//!
//! ## Does not own
//! - Which records a feed selects (`send_queue`)
//! - The SQLite twin (`send_queue_sqlite`)
//!
//! ## Boundary
//!
//! Changes to how Postgres stores or locks the queue should normally require
//! changes here. Changes to which records belong in it should not.
//!
//! Keep this module focused on the Postgres send queue.

use crate::migrate::{IntoAmError, now_iso8601};
use crate::postgres::PostgresStore;
use crate::send_queue::{
    HOLD_CLOSE, PushSettlement, QueuedSend, SYNC_APPLY_ACTOR, SendQueueStore, drop_lost_records,
    feed_kind, position_labels, read_peer_close, stored_position, ticket, unsent,
};
use crate::sync_store_rows::split_push_watermark;
use clio_types::{AmError, CloseOrigin};
use postgres::Transaction;

/// Taken shared by a write that reads the push position, and exclusive by the push that
/// moves it, until the commit of each. The key is this label and the bank.
const PUSH_POSITION_LOCK: &str = "push-position";

/// The shared SQL text with the placeholders of Postgres.
fn pg(sql: &str) -> String {
    sql.replace('?', "$")
}

/// The Postgres twin of `send_queue_sqlite::queue_if_passed`.
///
/// # Errors
/// Storage failures.
pub(crate) fn queue_if_passed(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    kind: &str,
    record_id: &str,
    actor: &str,
) -> Result<(), AmError> {
    if actor == SYNC_APPLY_ACTOR {
        return Ok(());
    }
    tx.execute(
        "SELECT pg_advisory_xact_lock_shared(hashtext($1 || ':' || $2))",
        &[&PUSH_POSITION_LOCK, &bank_id],
    )
    .am("send queue position lock")?;
    let cursors: Vec<(String, String)> = tx
        .query(
            "SELECT peer_id, cursor_token FROM sync_cursors
             WHERE bank_id = $1 AND peer_id = ANY($2)",
            &[&bank_id, &position_labels(kind).as_slice()],
        )
        .am("send queue position query")?
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    match stored_position(bank_id, kind, &cursors) {
        Some((stamp, id)) => queue_past(tx, bank_id, kind, record_id, &stamp, &id),
        None => Ok(()),
    }
}

/// The Postgres twin of `send_queue_sqlite::queue_unmoved`.
///
/// # Errors
/// Storage failures.
pub(crate) fn queue_unmoved(
    tx: &mut Transaction<'_>,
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
    tx: &mut Transaction<'_>,
    bank_id: &str,
    kind: &str,
    record_id: &str,
    stamp: &str,
    id: &str,
) -> Result<(), AmError> {
    let Some(feed) = feed_kind(kind) else {
        return Ok(());
    };
    tx.execute(
        &pg(&feed.queue_if_passed()),
        &[
            &bank_id,
            &kind,
            &record_id,
            &ticket(),
            &now_iso8601(),
            &stamp,
            &id,
        ],
    )
    .am("send queue write")?;
    Ok(())
}

/// The Postgres twin of `send_queue_sqlite::drop_lost`.
///
/// # Errors
/// Storage failures.
pub(crate) fn drop_lost(tx: &mut Transaction<'_>) -> Result<(), AmError> {
    for sql in drop_lost_records() {
        tx.execute(&sql, &[]).am("erase queued sends")?;
    }
    Ok(())
}

/// The Postgres twin of `send_queue_sqlite::hold_close`.
///
/// # Errors
/// Storage failures.
pub(crate) fn hold_close(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    mutation: &str,
) -> Result<bool, AmError> {
    let rows = tx.execute(&pg(HOLD_CLOSE), &[&bank_id, &mutation]);
    Ok(rows.am("hold close")? > 0)
}

impl SendQueueStore for PostgresStore {
    fn send_queue_page(&self, bank_id: &str, limit: usize) -> Result<Vec<QueuedSend>, AmError> {
        self.with_client(|client| {
            let rows = client
                .query(
                    "SELECT entity_kind, entity_id, ticket FROM sync_send_queue
                     WHERE bank_id = $1
                     ORDER BY COALESCE(held_at, ''), queued_at, entity_kind, entity_id LIMIT $2",
                    &[&bank_id, &crate::postgres_sync_rows::limit_i64(limit)],
                )
                .am("send queue page")?;
            Ok(rows
                .iter()
                .map(|row| QueuedSend {
                    kind: row.get(0),
                    record_id: row.get(1),
                    ticket: row.get(2),
                })
                .collect())
        })
    }

    fn send_queue_count(&self, bank_id: &str) -> Result<i64, AmError> {
        self.with_client(|client| {
            client
                .query_one(
                    "SELECT COUNT(*) FROM sync_send_queue WHERE bank_id = $1",
                    &[&bank_id],
                )
                .am("send queue count")
                .map(|row| row.get(0))
        })
    }

    fn peer_close_origin(
        &self,
        bank_id: &str,
        triple_id: &str,
    ) -> Result<Option<CloseOrigin>, AmError> {
        let column = self.with_client(|client| {
            let row = client
                .query_opt(
                    "SELECT peer_close FROM triples WHERE bank_id = $1 AND id = $2",
                    &[&bank_id, &triple_id],
                )
                .am("peer close read")?;
            Ok(row.and_then(|row| row.get::<_, Option<String>>(0)))
        })?;
        read_peer_close(column)
    }

    fn hold_sent_closes(&self, bank_id: &str, mutations: &[&str]) -> Result<(), AmError> {
        self.with_client(|client| {
            let mut tx = client.transaction().am("sent closes begin")?;
            for mutation in mutations {
                hold_close(&mut tx, bank_id, mutation)?;
            }
            tx.commit().am("sent closes commit")
        })
    }

    fn push_settle(&self, bank_id: &str, push: &PushSettlement<'_>) -> Result<(), AmError> {
        let Some(feed) = feed_kind(push.kind) else {
            return Ok(());
        };
        let now = now_iso8601();
        self.with_client(|client| {
            let mut tx = client.transaction().am("push settle begin")?;
            // An erasure takes this lock before it reads the queue, so a refused record
            // it destroys meanwhile is not queued again.
            crate::late_copy::lock_unnamed_copies(&mut tx)?;
            tx.execute(
                "SELECT pg_advisory_xact_lock(hashtext($1 || ':' || $2))",
                &[&PUSH_POSITION_LOCK, &bank_id],
            )
            .am("push settle position lock")?;
            for sent in &push.done {
                tx.execute(
                    "DELETE FROM sync_send_queue WHERE bank_id = $1 AND entity_kind = $2
                       AND entity_id = $3 AND ticket = $4",
                    &[&bank_id, &push.kind, &sent.record_id, &sent.ticket],
                )
                .am("push settle done")?;
            }
            let queue_stored = pg(&feed.queue_stored());
            let store = |tx: &mut Transaction<'_>, id: &str, held: Option<&str>| {
                tx.execute(
                    &queue_stored,
                    &[&bank_id, &push.kind, &id, &ticket(), &now, &held],
                )
                .am("push settle queue")
            };
            for (id, queued) in &push.held {
                if let Some(queued) = queued {
                    tx.execute(
                        "UPDATE sync_send_queue SET held_at = $5 WHERE bank_id = $1
                           AND entity_kind = $2 AND entity_id = $3 AND ticket = $4",
                        &[&bank_id, &push.kind, id, queued, &now],
                    )
                    .am("push settle held")?;
                } else {
                    store(&mut tx, id, Some(&now))?;
                }
            }
            if let Some((from, to)) = &push.advance {
                let (start, end) = (split_push_watermark(from), split_push_watermark(to));
                let passed = tx
                    .query(
                        &pg(&feed.passed_by_move()),
                        &[&bank_id, &start.0, &start.1, &end.0, &end.1],
                    )
                    .am("push settle passed")?
                    .iter()
                    .map(|row| (row.get(0), row.get(1)))
                    .collect();
                for id in unsent(passed, push) {
                    store(&mut tx, &id, None)?;
                }
                let [label, _] = position_labels(push.kind);
                let token = crate::push_watermark::encode_watermark(bank_id, to);
                crate::push_watermark::cursor_put_postgres(&mut tx, bank_id, &label, &token)?;
            }
            tx.commit().am("push settle commit")
        })
    }
}

#[cfg(test)]
#[path = "send_queue_postgres_tests.rs"]
mod send_queue_postgres_tests;
