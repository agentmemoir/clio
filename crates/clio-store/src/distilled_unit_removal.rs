// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for how a distilled unit's record remembers that
//! it lost a source to a discard and that admission refused its rebuild.
//!
//! ## Owns
//! - The record's removal and refused-rebuild transitions
//! - The claim drop the discard cascades and a wave share
//!
//! ## Does not own
//! - Which items quote withdrawn text (`distilled_withdrawn`)
//! - The cascade SQL (`sqlite_distilled_unit` / `postgres_distilled_cascade`)
//! - The rebuild and its admission (`clio-write`)
//! - The snapshot projection (`distilled_revision`)
//!
//! ## Boundary
//!
//! Changes to what a removal or a refusal records should require changes here.

use crate::distilled_referrer_rows::SOURCE_REMOVED_OPERATION;
use crate::distilled_referrers::removed_detail;
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};
use crate::store::Store;
use clio_types::{AmError, ErrorCode};

impl DistilledUnitRecord {
    /// A claimed source left active use. A refusal recorded before stays, also
    /// the one an earlier release stored as `revision_rejected`: the text still
    /// quotes what was withdrawn then.
    pub fn mark_source_removed(&mut self, at: &str) {
        let refused = self.rebuild_refused();
        self.stale_detail = refused.then(|| {
            let detail = self.stale_detail.take();
            detail.unwrap_or_else(|| STALE_REVISION_REJECTED.to_owned())
        });
        self.stale_reason = Some(STALE_SOURCE_REMOVED.to_owned());
        self.stale_at = Some(at.to_owned());
    }

    /// `claim` leaves the claim set, and the unit is stale for a removed
    /// source. The current revision's evidence list follows the claim set, so a
    /// source out of use stops counting toward the proof count; earlier
    /// revisions keep their entries as history. The hub is the exception:
    /// `claim_ids()` holds it as the unit's identity, so it keeps its entry.
    ///
    /// Returns the detail of the audit row that an erasure follows from the
    /// dropped claim to the unit.
    pub(crate) fn drop_claim(&mut self, claim: &str, at: &str) -> String {
        let claim_before = self.claim_ids().len();
        self.source_ids.retain(|id| id != claim);
        if claim != self.hub_id {
            self.drop_source_from_current_evidence(claim);
        }
        self.mark_source_removed(at);
        removed_detail(self, claim, claim_before)
    }

    /// Store what a discard of `claim` does to this unit, for a claim that
    /// reads withhold without one. `None` says nothing was written: the record
    /// moved first, or its current revision takes no write.
    ///
    /// # Errors
    /// Storage failures.
    pub fn remove_claim(
        &self,
        store: &dyn Store,
        claim: &str,
        at: &str,
        actor: &str,
    ) -> Result<Option<Self>, AmError> {
        let mut next = self.clone();
        let detail = serde_json::from_str(&next.drop_claim(claim, at))
            .map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))?;
        // The row first: one that names a claim the record still holds is
        // harmless, a dropped claim no row names is lost to an erasure.
        store.record_assoc_audit(
            &self.bank_id,
            SOURCE_REMOVED_OPERATION,
            Some(&self.item_id),
            actor,
            &detail,
        )?;
        let stored = store.update_distilled_unit_if_unchanged(self, &next, actor)?;
        Ok(stored.then_some(next))
    }

    /// Whether admission already refused to rebuild the unit as it stands.
    #[must_use]
    pub fn rebuild_refused(&self) -> bool {
        match self.stale_reason.as_deref() {
            Some(STALE_REVISION_REJECTED) => true,
            Some(STALE_SOURCE_REMOVED) => self.stale_detail.is_some(),
            _ => false,
        }
    }

    /// Admission refused the rebuild. A removal keeps its reason and gains the
    /// detail, so reads go on treating the unit as one that lost a source.
    pub fn mark_rebuild_refused(&mut self, detail: Option<String>, at: &str) {
        if self.stale_reason.as_deref() == Some(STALE_SOURCE_REMOVED) {
            self.stale_detail = detail.or_else(|| Some(STALE_REVISION_REJECTED.to_owned()));
        } else {
            self.stale_reason = Some(STALE_REVISION_REJECTED.to_owned());
            self.stale_detail = detail;
        }
        self.stale_at = Some(at.to_owned());
    }
}

#[cfg(test)]
#[path = "distilled_unit_removal_tests.rs"]
mod distilled_unit_removal_tests;
