// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the contract of the sync send queue: the
//! records a push has to send although their change stamps are not after the
//! push position, and the SQL text that decides which records those are.
//!
//! ## Owns
//! - [`SendQueueStore`] and its row models
//! - The `triples.peer_close` column: the peer's close that ended an edge, which the
//!   edge's own close names
//! - The `sync_closes` table: the triple closes this node took or sent
//! - What each feed kind selects past a position (`FeedKind`), written once for
//!   both backends
//!
//! ## Does not own
//! - The queue bodies of each backend (`send_queue_sqlite`, `send_queue_postgres`)
//! - The change feeds (`sync_records`, `postgres_sync_records`)
//! - What a push does with a queued record (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to which records the queue holds should normally require changes here.
//! Changes to how a record is packaged or acknowledged should not.
//!
//! Keep this module focused on the send queue contract.
//!
//! # Why no record is lost
//!
//! A write reads the position and queues its record in its own transaction. A push
//! moves the position in [`SendQueueStore::push_settle`], which also queues every
//! record the move passes without having sent it. The two are ordered: SQLite has
//! one writer, and Postgres takes the `push-position` advisory lock, shared by
//! writes and exclusive for the move. So a write either sees the new position or is
//! seen by the move. The move counts a record as sent only while its mark is the one
//! the push read with it.

use crate::migrate::{is_epoch_stamp, millis_to_rfc3339, valid_instant};
use crate::push_watermark::{PUSH_WATERMARK_LABEL, decode_watermark};
use crate::sync_store_rows::split_push_watermark;
use clio_types::{AmError, CloseOrigin, ErrorCode, PeerClose};

/// The actor of a write that applies a pulled change. The peer sent that record, so
/// it is not queued for the peer.
pub(crate) const SYNC_APPLY_ACTOR: &str = "sync-apply";

/// The label of the one shared cursor that came before the cursor of each kind.
const SHARED_WATERMARK_LABEL: &str = "push_wm";

/// The position of an empty watermark, which selects every record.
const FEED_START: &str = "1970-01-01T00:00:00Z";

/// A position after every stamp. It stands in for a cursor that cannot be read, so
/// the record is queued.
pub(crate) const FEED_END: &str = "9999-12-31T23:59:59Z";

/// One queued record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedSend {
    /// The feed kind of the record.
    pub kind: String,
    /// The id the feed of that kind orders by: the row id, or the attribute key of
    /// a persona record.
    pub record_id: String,
    /// Changes each time a write queues the record, so an answer to an earlier send
    /// does not remove a later change.
    pub ticket: String,
}

/// What one push settles for one feed kind.
#[derive(Debug, Default)]
pub struct PushSettlement<'a> {
    /// The feed kind.
    pub kind: &'a str,
    /// The watermark bodies the kind moves from and to. `None` keeps the position.
    pub advance: Option<(String, String)>,
    /// The id and the mark of each feed row this push handled.
    pub page: Vec<(String, String)>,
    /// Queued records the server accepted, or that have nothing left to send.
    pub done: Vec<QueuedSend>,
    /// Records the server refused, or that cannot be packaged yet, each with its
    /// ticket when it was queued. They stay queued behind the others.
    pub held: Vec<(String, Option<String>)>,
}

/// The queue of records a push sends next to its change feeds.
pub trait SendQueueStore {
    /// The queued records of a bank: first those no push has held, then the held
    /// ones, the longest held first.
    ///
    /// # Errors
    /// Storage failures.
    fn send_queue_page(&self, bank_id: &str, limit: usize) -> Result<Vec<QueuedSend>, AmError>;

    /// How many records of a bank are queued.
    ///
    /// # Errors
    /// Storage failures.
    fn send_queue_count(&self, bank_id: &str) -> Result<i64, AmError>;

    /// The first close behind the peer's close that ended a triple edge, or `None` for
    /// any other edge.
    ///
    /// # Errors
    /// Storage failures, or a stored value that cannot be read.
    fn peer_close_origin(
        &self,
        bank_id: &str,
        triple_id: &str,
    ) -> Result<Option<CloseOrigin>, AmError>;

    /// Record triple closes this node sends, by the ids of their mutations, so that a
    /// peer's copy of one changes nothing here even when the ended edge is gone.
    ///
    /// # Errors
    /// Storage failures.
    fn hold_sent_closes(&self, bank_id: &str, mutations: &[&str]) -> Result<(), AmError>;

    /// Record the answer to one push of one kind, in one transaction: remove what is
    /// done, keep what is held, move the position, and queue every record the move
    /// passes that is not in the handled page.
    ///
    /// # Errors
    /// Storage failures; nothing is recorded then.
    fn push_settle(&self, bank_id: &str, settlement: &PushSettlement<'_>) -> Result<(), AmError>;
}

/// Whether `stamp` names a later second than `than`. A stamp that names no instant is
/// compared as text.
pub(crate) fn later_second(stamp: &str, than: &str) -> bool {
    match (valid_instant(stamp), valid_instant(than)) {
        (Some(new), Some(held)) => new.div_euclid(1_000) > held.div_euclid(1_000),
        _ => stamp > than,
    }
}

/// The change stamp of a local write. `held` is the stamp of the record it replaces.
/// The write takes `stamp` when that names a later second, else the first second after
/// `held`, written as `stamp` is: a sync record names a version by its whole second, so
/// a second write inside one would be taken for the version a peer has. A value that
/// names no instant is kept.
pub(crate) fn later_stamp(held: Option<&str>, stamp: &str) -> String {
    match (held.and_then(valid_instant), valid_instant(stamp)) {
        (Some(old), Some(new)) if new.div_euclid(1_000) <= old.div_euclid(1_000) => {
            let next = (old.div_euclid(1_000) + 1).saturating_mul(1_000);
            if is_epoch_stamp(stamp) {
                next.to_string()
            } else {
                millis_to_rfc3339(next)
            }
        }
        _ => stamp.to_owned(),
    }
}

/// The watermark body that makes a change feed return one record: no stamp, and the
/// id of the record. No push writes such a body, because a stored row has a stamp.
#[must_use]
pub fn one_record_body(record_id: &str) -> String {
    format!("{}{record_id}", crate::sync_store_rows::WM_ENTITY_SEP)
}

/// The `triples.peer_close` value of an edge that a peer's close ends.
pub(crate) fn peer_close_column(close: &PeerClose<'_>) -> String {
    serde_json::to_string(&close.origin()).expect("a close origin serializes")
}

/// The close a `triples.peer_close` value holds.
pub(crate) fn read_peer_close(column: Option<String>) -> Result<Option<CloseOrigin>, AmError> {
    column
        .map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(|error| AmError::new(ErrorCode::Internal, format!("stored peer close: {error}")))
}

/// Record the first close `?2` of bank `?1` as held. It writes no row for one that is
/// held: `sync_closes` has it, or the journal took it, as it did before that table.
pub(crate) const HOLD_CLOSE: &str = "INSERT INTO sync_closes (bank_id, mutation_id)
     SELECT CAST(?1 AS text), CAST(?2 AS text)
     WHERE NOT EXISTS (SELECT 1 FROM sync_mutations
                       WHERE bank_id = ?1 AND sync_mutation_id = ?2)
     ON CONFLICT (bank_id, mutation_id) DO NOTHING";

/// A new ticket for a queued record.
pub(crate) fn ticket() -> String {
    crate::sqlite_snapshot::hex(&rand::random::<[u8; 16]>())
}

/// What the change feed of one kind reads.
pub(crate) struct FeedKind {
    table: &'static str,
    id: &'static str,
    /// The stamp the feed selects, orders and resumes by.
    stamp: &'static str,
    /// What tells a changed row from a sent one when the position passes it.
    mark: &'static str,
    /// The rows the feed can return at all.
    rows: &'static str,
}

/// The tables of the send queue feeds, by kind.
pub(crate) const FEED_KINDS: [(&str, FeedKind); 8] = [
    (
        "item",
        FeedKind {
            table: "items",
            id: "id",
            stamp: crate::sync_records::item_stamp!(),
            mark: crate::sync_records::item_mark!(),
            rows: "COALESCE(episodic_type, '') NOT IN ('task', 'failure') \
                   AND content_ciphertext IS NOT NULL AND NOT COALESCE(
                     (SELECT k.shredded_at IS NOT NULL FROM subject_bank_keys k
                      WHERE k.bank_id = items.bank_id AND k.subject_id = items.subject_id),
                     (SELECT k.shredded_at IS NOT NULL FROM subject_keys k
                      WHERE k.subject_id = items.subject_id), FALSE)",
        },
    ),
    (
        "assoc_edge",
        stamped("assoc_edges", "id", "last_updated_at"),
    ),
    (
        "triple",
        FeedKind {
            table: "triples",
            id: "id",
            stamp: "COALESCE(tx_until, valid_until, '')",
            mark: "COALESCE(tx_until, valid_until, '')",
            rows: "COALESCE(tx_until, valid_until, '') <> ''",
        },
    ),
    (
        "persona_stable",
        FeedKind {
            rows: "valid_until IS NULL",
            ..stamped("persona_stable_entries", "attr_key", CHANGED)
        },
    ),
    (
        "persona_preference",
        stamped("persona_preferences", "attr_key", CHANGED),
    ),
    ("belief", stamped("beliefs", "id", CHANGED)),
    ("task", stamped("task_records", "id", "created_at")),
    ("failure", stamped("failure_records", "id", "created_at")),
];

const CHANGED: &str = "COALESCE(updated_at, created_at)";

const fn stamped(table: &'static str, id: &'static str, stamp: &'static str) -> FeedKind {
    FeedKind {
        table,
        id,
        stamp,
        mark: stamp,
        rows: "1 = 1",
    }
}

/// The feed of `kind`, or `None` for a kind no feed carries.
pub(crate) fn feed_kind(kind: &str) -> Option<&'static FeedKind> {
    FEED_KINDS
        .iter()
        .find_map(|(name, feed)| (*name == kind).then_some(feed))
}

impl FeedKind {
    /// Whether the feed selects a row past the position bound to `stamp` and `id`.
    fn selects(&self, stamp: &str, id: &str) -> String {
        let (own, key) = (self.stamp, self.id);
        format!(
            "({stamp} = '{FEED_START}' OR {own} > {stamp} OR ({own} = {stamp} AND {key} > {id}))"
        )
    }

    /// Queue record `?3` of bank `?1` when the feed does not select it past the
    /// position `?6`, `?7`. Binds the kind to `?2`, the ticket to `?4` and the time
    /// to `?5`.
    pub(crate) fn queue_if_passed(&self) -> String {
        format!(
            "INSERT INTO sync_send_queue
               (bank_id, entity_kind, entity_id, ticket, queued_at)
             SELECT DISTINCT CAST(?1 AS text), CAST(?2 AS text), CAST(?3 AS text),
               CAST(?4 AS text), CAST(?5 AS text)
             FROM {table} WHERE bank_id = ?1 AND {id} = ?3 AND {rows} AND NOT {selects}
             ON CONFLICT (bank_id, entity_kind, entity_id) DO UPDATE SET
               ticket = excluded.ticket, queued_at = excluded.queued_at, held_at = NULL",
            table = self.table,
            id = self.id,
            rows = self.rows,
            selects = self.selects("?6", "?7"),
        )
    }

    /// The id and mark of each row of bank `?1` the feed selects past `?2`, `?3` and
    /// not past `?4`, `?5`.
    pub(crate) fn passed_by_move(&self) -> String {
        format!(
            "SELECT {id}, {mark} FROM {table}
             WHERE bank_id = ?1 AND {rows} AND {before} AND NOT {after}",
            table = self.table,
            id = self.id,
            mark = self.mark,
            rows = self.rows,
            before = self.selects("?2", "?3"),
            after = self.selects("?4", "?5"),
        )
    }

    /// Queue record `?3` of bank `?1` if it is stored and not queued yet. `?6` is the
    /// time it was held, if a push held it.
    pub(crate) fn queue_stored(&self) -> String {
        format!(
            "INSERT INTO sync_send_queue
               (bank_id, entity_kind, entity_id, ticket, queued_at, held_at)
             SELECT DISTINCT CAST(?1 AS text), CAST(?2 AS text), CAST(?3 AS text),
               CAST(?4 AS text), CAST(?5 AS text), CAST(?6 AS text)
             FROM {table} WHERE bank_id = ?1 AND {id} = ?3 AND {rows}
             ON CONFLICT (bank_id, entity_kind, entity_id) DO NOTHING",
            table = self.table,
            id = self.id,
            rows = self.rows,
        )
    }
}

/// Remove every queued record of a kind the store no longer holds, or holds without
/// content. A queued id can hold caller text, so an erasure leaves none behind.
pub(crate) fn drop_lost_records() -> impl Iterator<Item = String> {
    FEED_KINDS.iter().map(|(kind, feed)| {
        format!(
            "DELETE FROM sync_send_queue WHERE entity_kind = '{kind}' AND NOT EXISTS
               (SELECT 1 FROM {table} WHERE bank_id = sync_send_queue.bank_id
                  AND {table}.{id} = sync_send_queue.entity_id AND {rows})",
            table = feed.table,
            id = feed.id,
            rows = feed.rows,
        )
    })
}

/// The two cursor labels that can hold the position of `kind`.
pub(crate) fn position_labels(kind: &str) -> [String; 2] {
    [
        format!("{PUSH_WATERMARK_LABEL}{kind}"),
        SHARED_WATERMARK_LABEL.to_owned(),
    ]
}

/// The stamp and id a write compares its record with, from the stored cursors
/// (label, token) of its kind. `None` when no push has run: the feed then sends every
/// record. A bank that holds only the shared cursor, or a cursor that does not parse,
/// queues the record.
pub(crate) fn stored_position(
    bank_id: &str,
    kind: &str,
    cursors: &[(String, String)],
) -> Option<(String, String)> {
    let [own, _] = position_labels(kind);
    if cursors.is_empty() {
        return None;
    }
    let body = cursors
        .iter()
        .find(|(label, _)| *label == own)
        .and_then(|(_, token)| decode_watermark(bank_id, token).ok());
    Some(match body {
        Some(body) => split_push_watermark(&body),
        None => (FEED_END.to_owned(), String::new()),
    })
}

/// The rows a move passed that the push did not handle in the state it read them.
pub(crate) fn unsent(
    passed: Vec<(String, String)>,
    settlement: &PushSettlement<'_>,
) -> Vec<String> {
    let handled: std::collections::HashSet<&(String, String)> = settlement.page.iter().collect();
    passed
        .into_iter()
        .filter(|row| !handled.contains(row))
        .map(|(id, _)| id)
        .collect()
}

#[cfg(test)]
#[path = "send_queue_stamp_tests.rs"]
mod send_queue_stamp_tests;
#[cfg(test)]
#[path = "send_queue_tests.rs"]
pub(crate) mod send_queue_tests;
