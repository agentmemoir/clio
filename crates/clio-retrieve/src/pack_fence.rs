// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the fenced line a memory hit contributes to
//! a composed pack under the remaining budget.
//!
//! ## Owns
//! - `fenced_hit`: the hit's form and fenced line, with a rendering measured
//!   fenced so the budget fallback sees what the pack is charged
//!
//! ## Does not own
//! - The fence and its escaping (`clio_types::fence`)
//! - Form precedence (`pack_forms`) and section packing (`compose`)
//!
//! ## Boundary
//!
//! Changes to how a fenced hit meets the budget should normally require
//! changes here. Changes to the fence format should not.
//!
//! Keep this module focused on fencing a hit within the budget.

use crate::pack_forms::{HitForm, hit_form_text};
use crate::token::estimate_tokens;
use crate::types::ScoredHit;
use clio_config::retention_levels::PackFidelityDefault;
use clio_types::fence::memory_line;

/// The form a memory hit takes and the fenced line it contributes with
/// `remaining` tokens left.
///
/// A rendering is measured fenced: under the `exact` channel, one whose
/// fenced line does not fit falls to the marked reference, as
/// [`hit_form_text`] does for one that does not fit unfenced.
#[must_use]
pub fn fenced_hit(
    channel: PackFidelityDefault,
    remaining: usize,
    hit: &ScoredHit,
) -> (HitForm, String) {
    let pick = |left| {
        hit_form_text(
            channel,
            left,
            hit.hit.gist.as_deref(),
            hit.hit.exact_render.as_deref(),
            hit.snapshot_ref.as_deref(),
            &hit.hit.item_id,
        )
    };
    let (form, text) = pick(remaining);
    let line = memory_line(&hit.hit, &text);
    if form == HitForm::Exact
        && channel == PackFidelityDefault::Exact
        && estimate_tokens(&line) > remaining
    {
        let (form, text) = pick(0);
        return (form, memory_line(&hit.hit, &text));
    }
    (form, line)
}

#[cfg(test)]
#[path = "pack_fence_tests.rs"]
pub(crate) mod pack_fence_tests;
