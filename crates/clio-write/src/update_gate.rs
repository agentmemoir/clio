// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the admission gate a discrete update's
//! replacement revision passes before it is stored.
//!
//! ## Owns
//! - `UpdateAdmission`: the policy, neighbor source and sink the gate uses
//! - `admit_replacement`: structural validation, taxonomy and admission scoring
//!   of the replacement, with the superseded revision left out of its neighbors
//!
//! ## Does not own
//! - Update routing and the supersession write (see `update`)
//! - Scoring math and event shapes (see `clio-admission`)
//!
//! ## Boundary
//!
//! Changes to what a discrete update must pass before it is stored should
//! normally require changes here. Changes to scoring should not.
//!
//! Keep this module focused on gating the replacement revision.

use clio_admission::{
    AdmissionPolicy, Candidate, EventSink, GateRequest, SignalSource, candidate_text, gated_create,
};
use clio_types::{AmError, ErrorCode, MemoryItem, OpContext};

/// The admission gate inputs for a discrete update.
pub struct UpdateAdmission<'a> {
    /// Thresholds, priors, weights, and recency for the bank.
    pub policy: AdmissionPolicy<'a>,
    /// Neighbor texts for the novelty signal.
    pub signal_source: &'a dyn SignalSource,
    /// Telemetry sink for the accept or reject event.
    pub sink: &'a dyn EventSink,
}

/// Neighbors of a replacement without the revision it replaces: that text is
/// being superseded, so it must not count against the new value's novelty.
#[derive(Debug)]
struct WithoutPrior<'a> {
    inner: &'a dyn SignalSource,
    prior_text: String,
}

impl SignalSource for WithoutPrior<'_> {
    fn neighbor_texts(&self, item: &MemoryItem) -> Result<Vec<String>, AmError> {
        let mut texts = self.inner.neighbor_texts(item)?;
        texts.retain(|text| *text != self.prior_text);
        Ok(texts)
    }
}

/// Pass the replacement through the same gates as a stored write: structural
/// validation, the taxonomy check and admission scoring, exact duplicates
/// included. The admitted revision carries the score it earned and is handed
/// to `write`; the acceptance is reported only once that write succeeds.
///
/// # Errors
/// `InvalidArgument` when the gates refuse the value; structural or
/// `factor_unavailable` errors from the gate; whatever `write` returns.
pub(crate) fn admit_replacement(
    gate: &UpdateAdmission<'_>,
    ctx: &OpContext,
    timestamp: &str,
    prior: &MemoryItem,
    replacement: &MemoryItem,
    write: &mut dyn FnMut(&MemoryItem) -> Result<(), AmError>,
) -> Result<(), AmError> {
    let candidate = match (replacement.category, replacement.episodic_type) {
        (Some(category), _) => Candidate::Semantic(category),
        (None, Some(tag)) => Candidate::Episodic(tag),
        (None, None) => {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "the item has no category or episodic type to admit an update under",
            ));
        }
    };
    let source = WithoutPrior {
        inner: gate.signal_source,
        prior_text: candidate_text(prior),
    };
    let req = GateRequest {
        item: replacement,
        ctx,
        policy: gate.policy.clone(),
        sink: gate.sink,
        timestamp,
    };
    let decision = gated_create(&req, candidate, &source, write)?;
    if decision.pass {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::InvalidArgument,
        format!(
            "update refused by the admission gates; nothing was written ({})",
            decision
                .rejection_reason
                .as_deref()
                .unwrap_or("not admitted")
        ),
    ))
}

#[cfg(test)]
#[path = "update_gate_tests.rs"]
mod update_gate_tests;
