// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a wave does with an item out of use: a
//! discarded one, and a distilled unit that reads withhold, which counts as
//! discarded. A wave takes neither as a hub, a neighbour or a claim source, so
//! it never copies their text.
//!
//! ## Owns
//! - Whether a hub left active use
//! - The claims a unit loses because reads withhold them
//! - The marking of a refusal an earlier release stored, written again so that a
//!   peer, which holds no audit trail, withholds the unit too
//!
//! ## Does not own
//! - The withheld decision and the claim drop (`clio-store`)
//! - The rebuild of the unit (`hub_distill_reconcile`)
//! - Neighbour selection (`hub_distill_scan`)
//!
//! ## Boundary
//!
//! Changes to what a wave may copy text from should require changes here.

use super::HubDistillEngine;
use super::hub_distill_reconcile::erasure_dead;
use crate::hub_distill_model::DistillOutcome;
use clio_store::{
    DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED, unit_withheld,
};
use clio_types::{AmError, MemoryItem};

/// The outcome of a hub that left active use before a unit was distilled.
pub(super) fn hub_gone_outcome(hub_id: &str, item_id: String) -> DistillOutcome {
    DistillOutcome {
        hub_id: hub_id.to_owned(),
        item_id,
        status: "hub_gone".into(),
        admission_score: None,
        reason: Some("hub is not in active use".into()),
    }
}

impl HubDistillEngine {
    /// Whether `hub` is discarded, or a unit that reads withhold.
    pub(super) fn hub_left_use(&self, bank: &str, hub: &MemoryItem) -> Result<bool, AmError> {
        Ok(self.store.get_item_identity(bank, &hub.id)?.is_none()
            || unit_withheld(self.store.as_ref(), bank, hub)?)
    }

    /// Settle what reads withhold on `record` before it is reconciled: each
    /// claim of a withheld unit leaves it as a discarded source does, and a
    /// refusal that followed a removal is marked as this release marks one.
    /// `None` says the unit moved while it was being settled.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn settle_withheld(
        &self,
        bank: &str,
        record: &DistilledUnitRecord,
        current: &MemoryItem,
        actor: &str,
    ) -> Result<Option<DistilledUnitRecord>, AmError> {
        let store = self.store.as_ref();
        let at = self.now_canonical();
        let mut record = record.clone();
        if record.stale_reason.as_deref() == Some(STALE_REVISION_REJECTED)
            && unit_withheld(store, bank, current)?
        {
            let mut marked = record.clone();
            marked.mark_source_removed(&at);
            if !store.update_distilled_unit_if_unchanged(&record, &marked, actor)? {
                return Ok(None);
            }
            record = marked;
        }
        for claim in record.claim_ids() {
            // The hub stays a claim, so it is settled once.
            if claim == record.hub_id
                && record.stale_reason.as_deref() == Some(STALE_SOURCE_REMOVED)
            {
                continue;
            }
            let withheld = match store.get_memory_item(bank, &claim) {
                Ok(Some(item)) => unit_withheld(store, bank, &item)?,
                Ok(None) => false,
                Err(err) if erasure_dead(&err) => false,
                Err(err) => return Err(err),
            };
            if !withheld {
                continue;
            }
            let Some(next) = record.remove_claim(store, &claim, &at, actor)? else {
                return Ok(None);
            };
            record = next;
        }
        Ok(Some(record))
    }
}

#[cfg(test)]
#[path = "hub_distill_withheld_tests.rs"]
mod hub_distill_withheld_tests;
