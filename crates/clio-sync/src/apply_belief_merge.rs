// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding how an incoming belief merges with
//! the one a node holds.
//!
//! ## Owns
//! - The merge outcomes and the choice of the entries to append
//! - When two histories may merge though neither continues the other
//! - When the context of a received belief counts as corrected
//!
//! ## Does not own
//! - The belief apply effects and the conflict journal (`apply_records`)
//! - The order entries are read in (`clio-store` history queries)
//! - Which of two contexts stays (`clio-store` belief context order)
//!
//! ## Boundary
//!
//! The decision compares two loaded beliefs; it never writes.
//!
//! Keep this module focused on the merge decision.

use crate::apply::apply_freshness::writer_stamp_millis;
use clio_store::context_corrected_at;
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

/// When the context of a received belief was corrected, or `None` for never. A
/// correction moves the change stamp of its record, `sent`, to its own time or
/// later, so a time after `sent` is not one. The record alone decides, so every
/// node reads it alike, whenever it arrives.
pub(crate) fn received_correction(incoming: &BeliefObject, sent: &str) -> Option<i64> {
    context_corrected_at(incoming.context_as_of.as_deref(), &incoming.created_at)
        .filter(|at| writer_stamp_millis(sent).is_some_and(|sent| *at <= sent))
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
#[path = "apply_belief_context_order_tests.rs"]
mod apply_belief_context_order_tests;
#[cfg(test)]
#[path = "apply_belief_context_tests.rs"]
mod apply_belief_context_tests;
#[cfg(test)]
#[path = "apply_belief_merge_tests.rs"]
mod apply_belief_merge_tests;
