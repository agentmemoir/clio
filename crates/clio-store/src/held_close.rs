// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading a peer's triple close: what it ends, and
//! which edges show that this node holds it already.
//!
//! ## Owns
//! - The end and the record time of a close, which a copy takes from its first close
//! - The edges that show a held close where no id does
//!
//! ## Does not own
//! - The ids of the held closes (`sync_closes`, see `send_queue`)
//! - Which open edges a close leaves out (`migrate`)
//!
//! ## Boundary
//!
//! A close is known by its id and by the edge it names. A time stands for a close only
//! where an id can be missing: an edge ended by a release without `peer_close`, and a
//! copy from a release that does not say what it copies. Only the time a close was
//! recorded does, never an end a user chose, because two closes can state one end.

use crate::migrate::{close_stamp, millis_to_rfc3339, now_iso, valid_instant};
use clio_types::PeerClose;

/// The end a peer's close gives the fact, and the time it was recorded. A copy gives
/// those of its first close, whatever its sender stored. A time this build cannot place
/// falls back to the time the close travels with.
pub(crate) fn peer_end(close: &PeerClose<'_>) -> (String, String) {
    let first = close.origin();
    let travelled = valid_instant(close.at);
    // A copy is recorded with its first close or later.
    let recorded = valid_instant(&first.at)
        .filter(|at| close.copy_of.is_some() && travelled.is_some_and(|copy| *at <= copy))
        .map_or_else(|| close.at.to_owned(), millis_to_rfc3339);
    let end = first
        .stated
        .as_deref()
        .and_then(valid_instant)
        .map_or_else(|| recorded.clone(), millis_to_rfc3339);
    (end, recorded)
}

/// What shows that a peer's close is held.
pub(crate) struct HeldClose {
    /// The edges it names: the one the peer ended, and the first close's.
    pub edges: Vec<String>,
    /// The times it was recorded at, its own and the first close's.
    pub times: Vec<String>,
    /// The id of the first close.
    pub first: String,
    at: String,
}

/// An edge of the fact as it is stored.
pub(crate) struct StoredEdge<'a> {
    pub id: &'a str,
    pub tx_from: &'a str,
    pub valid_until: Option<&'a str>,
    pub tx_until: Option<&'a str>,
    /// The id of the first close that ended it, where a peer's did.
    pub ended_by: Option<&'a str>,
}

impl HeldClose {
    pub(crate) fn of(close: &PeerClose<'_>) -> Self {
        let first = close.origin();
        // An edge with a stated end and no close travels at that end, which it repeats in
        // `stated`. A release that does not repeat it shows it only by a time to come.
        let now = valid_instant(&now_iso());
        let chosen = |at: &str| {
            first.stated.as_deref() == Some(at) && first.at == at || valid_instant(at) > now
        };
        let times = [close.at, &first.at].map(str::to_owned);
        Self {
            edges: vec![close.edge.to_owned(), first.edge.clone()],
            times: times.into_iter().filter(|at| !chosen(at)).collect(),
            at: close.at.to_owned(),
            first: first.mutation,
        }
    }

    /// Whether `edge` shows that the close is held, as a node's own close is when it comes
    /// back: the first close ended it, the close names it and it has ended or states the
    /// same end, or it was ended at a time the close was recorded at.
    pub(crate) fn is_shown_by(&self, edge: &StoredEdge<'_>) -> bool {
        let same_time = |time: &str| self.times.iter().any(|at| at == time);
        let named = self.edges.iter().any(|id| id == edge.id);
        edge.ended_by == Some(self.first.as_str())
            || named && (edge.tx_until.is_some() || edge.valid_until == Some(self.at.as_str()))
            || edge.tx_until.is_some_and(same_time)
            || moved_from(edge).is_some_and(same_time)
    }
}

/// The record time of a close that [`close_stamp`] moved off, which only `valid_until`
/// still has. An edge that names the close that ended it needs no time.
fn moved_from<'a>(edge: &StoredEdge<'a>) -> Option<&'a str> {
    let ended = edge.tx_until?;
    edge.valid_until.filter(|at| {
        edge.ended_by.is_none() && *at != ended && close_stamp(edge.tx_from, at) == ended
    })
}

#[cfg(test)]
#[path = "held_close_tests.rs"]
mod held_close_tests;
