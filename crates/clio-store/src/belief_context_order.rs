// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the one order of belief contexts: which of two
//! contexts of a belief every node keeps, in whatever order it receives them.
//!
//! ## Owns
//! - When a context was corrected, read from a record or a stored row
//! - The order: the time of the correction, then the text
//! - How that time is written to a row
//!
//! ## Does not own
//! - The write of a kept context (`belief_context_correct`, `belief_tx`)
//! - Which confidence histories merge (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to which context wins should normally require changes here.
//! Changes to how a context is stored or sealed should not.
//!
//! Keep this module focused on the order of contexts.

use crate::migrate::{canonical_stamp, millis_to_rfc3339, stamp_instant};
use std::cmp::Ordering;

/// What a merge did with a received context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMerge {
    /// No text was lost to an undecided difference: both sides hold one text, or
    /// the received one was corrected later.
    Agreed,
    /// The held context is the greater one and stays against another text.
    HeldStays,
    /// Both were corrected at one time, or never, and the received text is the
    /// greater one. It replaced the held one.
    TieReplaced,
}

/// A context in the order every node shares. The fields compare in turn, and a
/// context that was never corrected comes before every correction. No node, clock
/// or arrival takes part, so the greatest of a set is the same everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RankedContext<'a> {
    /// When the context was corrected, as [`context_corrected_at`] reads it.
    pub(crate) corrected: Option<i64>,
    /// The context itself.
    pub(crate) text: &'a str,
}

/// Whether `received` replaces `held`, and what that means for the loser.
pub(crate) fn merge_contexts(
    held: Option<RankedContext<'_>>,
    received: RankedContext<'_>,
) -> (bool, ContextMerge) {
    let Some(held) = held else {
        return (true, ContextMerge::Agreed);
    };
    let replaces = received > held;
    let merge = match received.corrected.cmp(&held.corrected) {
        _ if received.text == held.text => ContextMerge::Agreed,
        _ if !replaces => ContextMerge::HeldStays,
        Ordering::Equal => ContextMerge::TieReplaced,
        _ => ContextMerge::Agreed,
    };
    (replaces, merge)
}

/// The instant a context was corrected, in epoch milliseconds of a whole second,
/// or `None` for one that never was.
///
/// `created_at` is no time here but a mark: a row whose context was never
/// corrected repeats its creation time in `context_as_of`. A time that names no
/// instant is no correction either.
#[must_use]
pub fn context_corrected_at(context_as_of: Option<&str>, created_at: &str) -> Option<i64> {
    let as_of = context_as_of.filter(|at| *at != created_at)?;
    stamp_instant(&canonical_stamp(as_of)?)
}

/// The `context_as_of` that [`context_corrected_at`] reads back as `corrected` in
/// a row created at `created_at`. A correction in the very second of the creation
/// is written with a fraction, because the creation time itself is the mark of a
/// context that was never corrected.
pub(crate) fn context_stamp(corrected: Option<i64>, created_at: &str) -> String {
    let Some(at) = corrected.map(millis_to_rfc3339) else {
        return created_at.to_owned();
    };
    if at == created_at {
        at.replace('Z', ".000Z")
    } else {
        at
    }
}

#[cfg(test)]
#[path = "belief_context_order_tests.rs"]
mod belief_context_order_tests;
