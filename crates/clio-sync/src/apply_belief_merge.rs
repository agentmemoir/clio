// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding how an incoming confidence history
//! merges with the one a node holds.
//!
//! ## Owns
//! - The merge outcomes and the choice of the entries to append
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

use clio_types::{BeliefObject, ConfidenceEntry};

/// Merge outcome between the stored trajectory and the incoming one.
pub(crate) enum Merge<'a> {
    /// The stored trajectory holds every incoming entry: no durable append, but
    /// the mutation applies so the journal self-heals (and a differing wire
    /// context can land as a replicated correction).
    LocalAhead,
    /// The incoming trajectory holds every stored entry: append these.
    Extends(Vec<&'a ConfidenceEntry>),
    /// Each side holds an entry the other lacks, or the subjects differ:
    /// insert-only history cannot merge.
    Diverged,
}

/// Decide by containment, not by position: a sender can add an entry older than
/// the newest one the receiver holds. Each held entry matches one incoming
/// entry, so a repeated entry counts as often as it is held.
pub(crate) fn merge_position<'a>(stored: &BeliefObject, incoming: &'a BeliefObject) -> Merge<'a> {
    if stored.subject_id != incoming.subject_id {
        return Merge::Diverged;
    }
    let mut unmatched: Vec<&ConfidenceEntry> = stored.confidence_history.iter().collect();
    let mut missing = Vec::new();
    for entry in &incoming.confidence_history {
        match unmatched.iter().position(|held| *held == entry) {
            Some(at) => {
                unmatched.remove(at);
            }
            None => missing.push(entry),
        }
    }
    if missing.is_empty() {
        Merge::LocalAhead
    } else if unmatched.is_empty() {
        Merge::Extends(missing)
    } else {
        Merge::Diverged
    }
}

#[cfg(test)]
#[path = "apply_belief_merge_tests.rs"]
mod apply_belief_merge_tests;
