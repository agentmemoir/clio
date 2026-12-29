// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for packaging the client's outgoing change feed
//! into `sync_payload` batches: item, association-edge, and closed-triple
//! mutations plus the context-bearing domain records (persona stable entries,
//! persona preferences, beliefs, task and failure records), each sealed with
//! the node's optional sync cipher before push, and the durable per-kind push
//! watermark cursors that page that feed.
//!
//! ## Owns
//! - `push_bank` (local feed and send queue → wire mutations → remote push →
//!   settlement)
//! - What the answer means for each kind (`KindPush`): which records are done,
//!   which stay queued, and whether the cursor advances
//!
//! ## Does not own
//! - The read of a feed page (`client_feed_kinds`)
//! - The send queue itself, and the transaction that settles it with the cursor
//!   (`clio-store` `SendQueueStore`)
//! - The per-kind watermark cursors themselves: their keys, their read and
//!   one-shot shared-cursor conversion, and their writes
//!   (`client_feed_cursor_conversion`)
//! - Per-row mutation packaging (`client_feed_package`)
//! - Pull/apply/cursor policy (see `client`)
//! - Wire envelope shapes (see `protocol`)
//! - Change-feed SQL (see `clio-store` `SyncStore`)
//!
//! ## Boundary
//!
//! Changes to how local rows become outbound mutations and how the per-kind
//! cursors advance should normally require changes here. Changes to pull or
//! status behavior should not.
//!
//! Keep this module focused on push-side change-feed packaging.
//!
//! # Per-kind push watermarks
//!
//! Each of the eight feed kinds (item, assoc edge, triple, persona stable,
//! persona preference, belief, task, failure) owns its own durable cursor
//! `push_wm:<kind>`, so one big feed cannot freeze the other kinds'
//! backlogs. A kind's own cursor is the only resume point for that kind; the
//! `push` cursor (the response cursor) is unchanged.
//!
//! The cursor token body is the canonical compound `stamp\u{1f}entity_id`,
//! the same tiebreak the packaged mutation uses, except task versions (their
//! tiebreak is the version record id). Each feed SQL resumes strictly after
//! `(stamp, entity_id)` in `ORDER BY stamp, entity_id` order, so a page-full
//! push advances safely and rows sharing a stamp are never skipped.
//!
//! A kind without its own cursor converts the retired shared `push_wm`
//! cursor once (see `kind_watermark`); a bank with neither cursor starts
//! from the canonical empty-watermark sentinel (`sync_store_rows` mirrors
//! this body format).
//!
//! A kind whose feed rows were skipped during packaging (carrier item missing
//! locally, missing assoc edge or triple) does not advance: it re-sends from
//! its current cursor and peer-side dedupe absorbs the re-sends until the
//! carrier arrives, without blocking the other kinds.
//!
//! # Send queue
//!
//! A record written with a stamp the cursor has already passed is not in the feed:
//! the store queues it, and each push sends the queue next to the feed pages. A row
//! the server refuses goes to the queue too, and so does an item this device cannot
//! open, so its kind still advances. It is tried again after the records no push has
//! held.

use crate::client::SyncClientConfig;
use crate::http::{accepted_answer, post_json_status};
use crate::protocol::{
    BankSyncStatus, PushAck, RefusedRow, SyncMutation, SyncPayload, join_watermark_body,
};
use clio_store::{DeadLetterStatus, PushSettlement, QueuedSend, one_record_body};
use clio_types::{AmError, ErrorCode};
use kinds::{FeedRow, Packed, feed_page};

#[path = "client_feed_kinds.rs"]
mod kinds;

#[path = "client_feed_package.rs"]
pub(crate) mod package;

#[path = "client_feed_cursor_conversion.rs"]
pub(crate) mod cursor_conversion;

pub(crate) use cursor_conversion::{
    PUSH_KINDS, fold_item_position, item_row_stamps, kind_watermark,
};

/// What one push does for one feed kind.
struct KindPush {
    kind: &'static str,
    /// The watermark body the page was read from.
    from: String,
    /// The position after the page.
    last: Option<(String, String)>,
    /// A row of the page cannot be sent yet, so the position holds.
    skipped: bool,
    /// The id and stamp of each row of the page.
    page: Vec<(String, String)>,
    /// The place in the payload and the record id of each row that goes out.
    sent: Vec<(usize, String)>,
    /// The queued records of the kind, as the push found them.
    queued: Vec<QueuedSend>,
    /// Queued records with nothing left to send.
    done: Vec<QueuedSend>,
    /// Queued records that cannot be sent yet.
    held: Vec<(String, Option<String>)>,
}

impl KindPush {
    fn new(kind: &'static str, from: String, queue: &[QueuedSend]) -> Self {
        Self {
            kind,
            from,
            last: None,
            skipped: false,
            page: Vec::new(),
            sent: Vec::new(),
            queued: queue.iter().filter(|q| q.kind == kind).cloned().collect(),
            done: Vec::new(),
            held: Vec::new(),
        }
    }

    fn ticket(&self, id: &str) -> Option<&QueuedSend> {
        self.queued.iter().find(|queued| queued.record_id == id)
    }

    /// Take the feed page that starts at `from`.
    fn take_page(&mut self, rows: Vec<FeedRow>, full: bool, mutations: &mut Vec<SyncMutation>) {
        self.last = rows.last().map(|row| (row.stamp.clone(), row.id.clone()));
        // An item page that is not full has seen every row the predicate selects,
        // so the kind advances past every stamp it compared, not just the last
        // row's ordering stamp: a post-dated close would otherwise re-send forever.
        if self.kind == "item" && !full {
            self.last = None;
            for row in &rows {
                fold_item_position(&mut self.last, &row.id, &[&row.reach]);
            }
        }
        for row in rows {
            match row.packed {
                Packed::Send(mutation) => {
                    self.sent.push((mutations.len(), row.id.clone()));
                    mutations.push(*mutation);
                }
                Packed::Nothing => {}
                Packed::Hold => self.skipped = true,
                Packed::Unopened => {
                    let ticket = self.ticket(&row.id).map(|queued| queued.ticket.clone());
                    self.held.push((row.id.clone(), ticket));
                }
            }
            self.page.push((row.id, row.stamp));
        }
    }

    /// Add the queued records the page did not already send, while the payload has
    /// `room`.
    fn take_queued(
        &mut self,
        cfg: &SyncClientConfig,
        bank: &str,
        room: usize,
        mutations: &mut Vec<SyncMutation>,
    ) -> Result<(), AmError> {
        for queued in &self.queued {
            let id = &queued.record_id;
            let taken = self.sent.iter().any(|(_, sent)| sent == id)
                || self.held.iter().any(|(held, _)| held == id);
            if taken || mutations.len() >= room {
                continue;
            }
            let rows = feed_page(cfg, bank, self.kind, &one_record_body(id), 1, |_| true)?;
            match rows.into_iter().next() {
                Some(FeedRow {
                    packed: Packed::Send(mutation),
                    ..
                }) => {
                    self.sent.push((mutations.len(), id.clone()));
                    mutations.push(*mutation);
                }
                Some(FeedRow {
                    packed: Packed::Hold | Packed::Unopened,
                    ..
                }) => self.held.push((id.clone(), Some(queued.ticket.clone()))),
                // Erased, or no longer a change the feed carries.
                _ => self.done.push(queued.clone()),
            }
        }
        Ok(())
    }

    /// What the store records after the answer, and the ids the server refused.
    ///
    /// The stamp of the advance is always the store's own row text, never the
    /// mutation's wire stamp. A store column may carry epoch millis while the
    /// wire carries canonical ISO-8601, and every feed predicate compares
    /// that column to this cursor as text: an ISO cursor over millis rows
    /// selects nothing, and the kind silently reports an empty backlog forever.
    ///
    /// A refusal does not hold the cursor: the refused row is queued in the same
    /// transaction, so the rows after it go out and it is not lost.
    fn settle(
        self,
        mutations: &[SyncMutation],
        rejected: &[String],
    ) -> (PushSettlement<'static>, Vec<String>) {
        let mut settlement = PushSettlement {
            kind: self.kind,
            advance: None,
            page: Vec::new(),
            done: self.done.clone(),
            held: self.held.clone(),
        };
        let mut refused = Vec::new();
        for (at, id) in &self.sent {
            let queued = self.ticket(id);
            if rejected.contains(&mutations[*at].sync_mutation_id) {
                let ticket = queued.map(|queued| queued.ticket.clone());
                settlement.held.push((id.clone(), ticket));
                refused.push(id.clone());
            } else {
                settlement.done.extend(queued.cloned());
            }
        }
        if let (false, Some((stamp, entity))) = (self.skipped, &self.last) {
            settlement.advance = Some((self.from, join_watermark_body(stamp, entity)));
            settlement.page = self.page;
        }
        (settlement, refused)
    }
}

/// The answers to the requests of one push.
#[derive(Default)]
struct Answer {
    /// The cursor of the last accepted request.
    cursor: Option<String>,
    /// The mutations the server refused.
    rejected: Vec<String>,
}

/// Send `mutations` in order and collect the answers.
///
/// A server up to v0.4.3 answers for the whole request when its store refuses one
/// record, and does not name it. The request is then sent again in halves, until the
/// refused record stands alone. The server knows what it already took by its id.
///
/// # Errors
/// Transport, auth, or a failure that is not the refusal of a record.
fn send(
    cfg: &SyncClientConfig,
    remote: &str,
    bank: &str,
    mutations: &[SyncMutation],
    answer: &mut Answer,
) -> Result<(), AmError> {
    let payload = SyncPayload {
        device_id: cfg.device_id.clone(),
        bank: bank.to_owned(),
        mutations: mutations.to_vec(),
    };
    let (status, value) = post_json_status(
        remote,
        cfg.tls_ca.as_deref(),
        "/sync/push",
        cfg.token.as_deref(),
        &serde_json::to_value(&payload).expect("serialize payload"),
    )?;
    // The codes a store refuses one record with. Any other code is a failure to write.
    let refusals = [ErrorCode::InvalidArgument, ErrorCode::OutOfRange];
    if status == 500 && refusals.iter().any(|code| value["code"] == code.as_str()) {
        match mutations {
            [] => {}
            [refused] => {
                answer.rejected.push(refused.sync_mutation_id.clone());
                return Ok(());
            }
            _ => {
                let (first, second) = mutations.split_at(mutations.len() / 2);
                send(cfg, remote, bank, first, answer)?;
                return send(cfg, remote, bank, second, answer);
            }
        }
    }
    let ack: PushAck = accepted_answer(status, value)?;
    answer.cursor = Some(ack.cursor);
    answer.rejected.extend(ack.rejected);
    Ok(())
}

/// Push one bank's outgoing feed and send queue, and settle each kind on ack.
///
/// # Errors
/// Transport, auth, or transient storage failures (cursors and queue unchanged).
pub(crate) fn push_bank(
    cfg: &SyncClientConfig,
    remote: &str,
    bank: &str,
) -> Result<BankSyncStatus, AmError> {
    let page = crate::PULL_PAGE_LIMIT;
    let mut mutations = Vec::new();
    let mut kinds = Vec::new();
    // Read before any record, so a ticket is never newer than what is sent for it.
    let queue = cfg.sync.send_queue_page(bank, page)?;
    for kind in PUSH_KINDS {
        let mut push = KindPush::new(kind, kind_watermark(cfg, bank, kind)?, &queue);
        let changed = |id: &str| push.ticket(id).is_some();
        let rows = feed_page(cfg, bank, kind, &push.from, page, changed)?;
        let full = rows.len() >= page;
        push.take_page(rows, full, &mut mutations);
        kinds.push(push);
    }
    // The server takes one full page of each kind in one push.
    let room = PUSH_KINDS.len() * page;
    for push in &mut kinds {
        push.take_queued(cfg, bank, room, &mut mutations)?;
    }

    let mut answer = Answer::default();
    send(cfg, remote, bank, &mutations, &mut answer)?;
    if let (true, Some(cursor)) = (answer.rejected.is_empty(), &answer.cursor) {
        cfg.sync.cursor_set(bank, "push", cursor)?;
    }
    let mut refused_rows = Vec::new();
    for push in kinds {
        let (settlement, refused) = push.settle(&mutations, &answer.rejected);
        cfg.sync.push_settle(bank, &settlement)?;
        refused_rows.extend(refused.into_iter().map(|record_id| RefusedRow {
            entity_kind: settlement.kind.to_owned(),
            record_id,
        }));
    }
    Ok(BankSyncStatus {
        bank_id: bank.to_owned(),
        push_cursor: match answer.cursor {
            None => cfg.sync.cursor_get(bank, "push")?,
            cursor => cursor,
        },
        pull_cursor: cfg.sync.cursor_get(bank, "pull")?,
        pending_push: pending_push(cfg, bank)?,
        dead_letter_open: cfg.sync.dead_letter_count(bank, DeadLetterStatus::Open)?,
        conflicts: cfg.sync.conflict_count(bank)?,
        stale_refused: crate::apply::stale_refused(cfg.sync.as_ref(), bank)?,
        conflict_sample: Vec::new(),
        refused_rows,
    })
}

/// Outbound mutation count for `bank`: each feed kind's rows past that kind's
/// own push watermark (item, assoc edge, triple, persona stable/preference,
/// belief, task, failure; the retired shared `push_wm` converts once), and the
/// records in the send queue.
/// `push_bank`, `pull_bank`, and `sync_status` report it, never a hard-coded
/// zero. Bounded by `PULL_PAGE_LIMIT` per kind and approximate: it never
/// subtracts rows a push would skip for a missing carrier.
pub(crate) fn pending_push(cfg: &SyncClientConfig, bank: &str) -> Result<i64, AmError> {
    let mut count = 0usize;
    for kind in PUSH_KINDS {
        let since = kind_watermark(cfg, bank, kind)?;
        count += feed_kind_count(cfg, bank, kind, &since)?;
    }
    let queued = cfg.sync.send_queue_count(bank)?;
    Ok(i64::try_from(count)
        .unwrap_or(i64::MAX)
        .saturating_add(queued))
}

/// One kind's next feed page size (bounded by `PULL_PAGE_LIMIT`), used for
/// the pending counts. The `since` body is the kind's compound watermark.
pub(crate) fn feed_kind_count(
    cfg: &SyncClientConfig,
    bank: &str,
    kind: &str,
    since: &str,
) -> Result<usize, AmError> {
    let page = crate::PULL_PAGE_LIMIT;
    Ok(match kind {
        "item" => cfg.sync.feed_items(bank, since, page)?.len(),
        "assoc_edge" => cfg.sync.feed_assoc(bank, since, page)?.len(),
        "triple" => cfg.sync.feed_triples(bank, since, page)?.len(),
        "persona_stable" => cfg.sync.feed_persona_stable(bank, since, page)?.len(),
        "persona_preference" => cfg.sync.feed_persona_preferences(bank, since, page)?.len(),
        "belief" => cfg.sync.feed_beliefs(bank, since, page)?.len(),
        "task" => cfg.sync.feed_tasks(bank, since, page)?.len(),
        "failure" => cfg.sync.feed_failures(bank, since, page)?.len(),
        _ => 0,
    })
}

#[cfg(test)]
#[path = "client_feed_close_tests.rs"]
mod client_feed_close_tests;
#[cfg(test)]
#[path = "client_feed_distilled_tests.rs"]
mod client_feed_distilled_tests;
#[cfg(test)]
#[path = "client_feed_documentation_tests.rs"]
mod client_feed_documentation_tests;
#[cfg(test)]
#[path = "client_feed_queue_tests.rs"]
mod client_feed_queue_tests;
#[cfg(test)]
#[path = "client_feed_refusal_tests.rs"]
mod client_feed_refusal_tests;
#[cfg(test)]
#[path = "client_feed_stamp_hold_tests.rs"]
mod client_feed_stamp_hold_tests;
#[cfg(test)]
#[path = "client_feed_tests.rs"]
mod client_feed_tests;
#[cfg(test)]
#[path = "client_feed_wm_page_tests.rs"]
mod client_feed_wm_page_tests;
#[cfg(test)]
#[path = "client_feed_wm_tests.rs"]
mod client_feed_wm_tests;
