// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding how an incoming belief merges with
//! the one a node holds: its confidence history and its context.
//!
//! ## Owns
//! - The merge outcomes and the choice of the entries to append
//! - When two histories may merge though neither continues the other
//! - Which of two contexts is the later one, and the time a received one gets
//!
//! ## Does not own
//! - The belief apply effects and the conflict journal (`apply_records`)
//! - The order entries are read in (`clio-store` history queries)
//!
//! ## Boundary
//!
//! The decision compares two loaded beliefs; it never writes.
//!
//! Keep this module focused on the merge decision.

use crate::apply::apply_freshness::writer_stamp_millis;
use clio_types::{BeliefObject, ConfidenceEntry};

/// Merge outcome between the stored trajectory and the incoming one.
pub(crate) enum Merge<'a> {
    /// Nothing to append, but the mutation applies so the journal self-heals
    /// (and a differing wire context can land as a replicated correction).
    LocalAhead,
    /// Append these, in this order.
    Extends(Vec<&'a ConfidenceEntry>),
    /// The histories do not merge, or the subjects differ.
    Diverged,
}

/// Where one history is a prefix of the other, the receiver takes the rest of
/// the longer one. Any other pair merges only under one context, and only if the
/// receiver holds all of the incoming history in its order already, or reads
/// exactly that history after appending what it lacks. So such a merge replaces
/// no context and never reorders entries of one time.
pub(crate) fn merge_position<'a>(stored: &BeliefObject, incoming: &'a BeliefObject) -> Merge<'a> {
    if stored.subject_id != incoming.subject_id {
        return Merge::Diverged;
    }
    let (held, sent) = (&stored.confidence_history, &incoming.confidence_history);
    let shared = held.len().min(sent.len());
    if held[..shared] == sent[..shared] {
        let tail: Vec<_> = sent[shared..].iter().collect();
        return if tail.is_empty() {
            Merge::LocalAhead
        } else {
            Merge::Extends(tail)
        };
    }
    if stored.context != incoming.context {
        return Merge::Diverged;
    }
    if rest_after(sent, held).is_some() {
        return Merge::LocalAhead;
    }
    let Some(missing) = rest_after(held, sent) else {
        return Merge::Diverged;
    };
    // Stores read by `as_of`, then by insertion, so a stable sort of the held
    // entries followed by the appended ones is the order after the append.
    let mut read: Vec<_> = held.iter().chain(missing.iter().copied()).collect();
    read.sort_by(|a, b| a.as_of.cmp(&b.as_of));
    if read.into_iter().eq(sent) {
        Merge::Extends(missing)
    } else {
        Merge::Diverged
    }
}

/// What a receiver does with the context of a belief whose histories merge.
pub(crate) enum ContextMerge<'a> {
    /// The sender states no context, or the one already held.
    Keep,
    /// The sender's context is the later one.
    Correct(&'a str),
    /// The sender's context is not later than the held one, which stays.
    Stale,
}

/// A sender can append to a belief before it sees a correction of its context, so
/// a context that differs is a correction only if it was corrected later.
pub(crate) fn merge_context<'a>(
    stored: &BeliefObject,
    incoming: &'a BeliefObject,
) -> ContextMerge<'a> {
    let Some(context) = incoming.context.as_deref() else {
        return ContextMerge::Keep;
    };
    match stored.context.as_deref() {
        Some(held) if held == context => ContextMerge::Keep,
        Some(_) if corrected_millis(incoming) <= corrected_millis(stored) => ContextMerge::Stale,
        _ => ContextMerge::Correct(context),
    }
}

/// When the context of `belief` was corrected, or `None`, which orders before
/// every correction, for the context it was created with. The creation time
/// orders nothing, so a wrong one cannot win over a correction.
fn corrected_millis(belief: &BeliefObject) -> Option<i64> {
    let at = writer_stamp_millis(belief.context_as_of.as_deref()?)?;
    (Some(at) != writer_stamp_millis(&belief.created_at)).then_some(at)
}

/// The time to store a received context under: that of its correction, or the
/// creation time. A correction moves the change stamp of its record, `sent`, to
/// its own time or later, so a time after `sent` is not one. The record alone
/// decides, so every node orders it alike, whenever it arrives.
pub(crate) fn received_context_time(incoming: &BeliefObject, sent: &str) -> String {
    incoming
        .context_as_of
        .as_ref()
        .filter(|_| {
            corrected_millis(incoming).is_some_and(|at| Some(at) <= writer_stamp_millis(sent))
        })
        .unwrap_or(&incoming.created_at)
        .clone()
}

/// What is left of `whole` after matching `part` against it in order, or `None`
/// if `whole` does not hold all of `part` in that order.
fn rest_after<'a>(
    part: &[ConfidenceEntry],
    whole: &'a [ConfidenceEntry],
) -> Option<Vec<&'a ConfidenceEntry>> {
    let mut part = part.iter().peekable();
    let rest = whole
        .iter()
        .filter(|entry| part.next_if_eq(entry).is_none())
        .collect();
    part.next().is_none().then_some(rest)
}

#[cfg(test)]
#[path = "apply_belief_context_tests.rs"]
mod apply_belief_context_tests;
#[cfg(test)]
#[path = "apply_belief_merge_tests.rs"]
mod apply_belief_merge_tests;
