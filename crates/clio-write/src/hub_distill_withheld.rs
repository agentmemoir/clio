// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a wave settles on a unit before it
//! rebuilds it. A wave copies no hub or source that quotes withdrawn text, and a
//! unit that names one which is lost for good has lost that source.
//!
//! ## Owns
//! - The outcome of a hub a wave may not copy
//! - The claims a unit has lost
//! - The claim set a rebuild keeps, and the sources whose text it copies
//! - The marking of a refusal an earlier release stored, written again so that a
//!   peer, which holds no audit trail, withholds the unit too
//!
//! ## Does not own
//! - Which items quote withdrawn text, and the claim drop (`clio-store`)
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
    AssocPolicy, DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED, SourceUse,
    unit_withheld,
};
use clio_types::{AmError, MemoryItem};

/// The outcome of a hub a wave may not copy, before a unit was distilled.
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
    /// Settle what `record` has lost before it is reconciled: a lost hub or
    /// claim leaves it as a discarded source does, and a refusal that followed
    /// a removal is marked as this release marks one.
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
            self.walks.clear();
            record = marked;
        }
        self.walks.refresh(store, bank)?;
        for claim in record.claim_ids() {
            // The hub stays a claim, so it is settled once.
            if claim == record.hub_id
                && record.stale_reason.as_deref() == Some(STALE_SOURCE_REMOVED)
            {
                continue;
            }
            let lost = match store.get_memory_item(bank, &claim) {
                Ok(Some(item)) => self.walks.use_of(store, bank, &item)? == SourceUse::Lost,
                Ok(None) => false,
                Err(err) if erasure_dead(&err) => false,
                Err(err) => return Err(err),
            };
            if !lost {
                continue;
            }
            let Some(next) = record.remove_claim(store, &claim, &at, actor)? else {
                return Ok(None);
            };
            record = next;
            self.walks.clear();
        }
        Ok(Some(record))
    }

    /// The claim-set source items, in claim order: a unit whose claim set is
    /// settled rebuilds from the record's own ids only; any other unit's claim set
    /// grows with the recomputed selection, never shrinks (only the discard
    /// cascade removes ids, and it settles the claim set when it does). The unit's
    /// own lineage ids are excluded from the growth: its cross-reference and
    /// co-activation edges name itself, and a unit must never claim itself. At
    /// first distillation the lineage has no edges, so the selection is unchanged
    /// there. Unreadable sources are skipped and drop out of the rebuilt claim set.
    /// Returns the claim ids, then the sources whose text the rebuild copies: one
    /// waiting for its own rebuild stays claimed and is not copied.
    pub(super) fn claim_source_items(
        &self,
        bank: &str,
        record: &DistilledUnitRecord,
        policy: &AssocPolicy,
    ) -> Result<(Vec<String>, Vec<MemoryItem>), AmError> {
        let lineage: std::collections::BTreeSet<String> = (1..=record.revision)
            .map(|n| clio_store::revision_item_id(&record.item_id, n))
            .collect();
        let mut claim: Vec<String> = record.source_ids.clone();
        // Growth is gated on the claim set being unsettled, not on the unit being
        // unmarked: a unit whose source was merely edited keeps growing with the
        // recomputed selection, because an edit removed no id.
        if !record.claim_set_settled() {
            for neighbor in self.top_neighbors(bank, &record.hub_id, policy)? {
                if !claim.contains(&neighbor.id) && !lineage.contains(&neighbor.id) {
                    claim.push(neighbor.id);
                }
            }
        }
        let (mut ids, mut copied) = (Vec::new(), Vec::new());
        self.walks.refresh(self.store.as_ref(), bank)?;
        for id in claim {
            match self.store.get_memory_item(bank, &id) {
                Ok(Some(item)) => match self.walks.use_of(self.store.as_ref(), bank, &item)? {
                    SourceUse::Usable => {
                        ids.push(id);
                        copied.push(item);
                    }
                    SourceUse::Waiting => ids.push(id),
                    SourceUse::Lost => {}
                },
                Ok(None) => {}
                Err(err) if erasure_dead(&err) => {}
                Err(err) => return Err(err),
            }
        }
        Ok((ids, copied))
    }
}

#[cfg(test)]
#[path = "hub_distill_withheld_tests.rs"]
mod hub_distill_withheld_tests;
