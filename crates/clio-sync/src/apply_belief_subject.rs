// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the subject a replicated belief lands under:
//! an erased subject is refused, and the generated `belief:<proposition>`
//! subject an earlier version wrote takes its keyed form.
//!
//! ## Boundary
//!
//! Changes to how a replayed subject is admitted should normally require
//! changes here. Changes to the merge rules should not.

use clio_store::SyncStore;
use clio_types::{AmError, BeliefObject};

/// `false` when the subject, under either of its forms, was erased in the
/// belief's bank.
/// Otherwise `belief` carries the subject to store.
pub(crate) fn admit_subject(
    sync: &dyn SyncStore,
    belief: &mut BeliefObject,
) -> Result<bool, AmError> {
    if sync.subject_is_shredded(&belief.bank_id, &belief.subject_id)? {
        return Ok(false);
    }
    let Some(keyed) =
        clio_store::keyed_generated_subject(&belief.subject_id, &belief.proposition, &belief.id)
    else {
        return Ok(true);
    };
    if sync.subject_is_shredded(&belief.bank_id, &keyed)? {
        return Ok(false);
    }
    belief.subject_id = keyed;
    Ok(true)
}

#[cfg(test)]
#[path = "apply_belief_subject_tests.rs"]
mod apply_belief_subject_tests;
