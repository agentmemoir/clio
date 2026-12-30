// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a discard leaves behind on a distilled
//! unit that no wave can rebuild: how the record remembers a refused rebuild,
//! and which revision items the read surfaces withhold.
//!
//! A unit copies its sources word for word, so one that lost a source still
//! quotes it until a wave rebuilds it. While a wave is still to come the unit
//! is only stale. It is withheld when no wave can rebuild it: its hub was
//! discarded, no source is left, or admission refused the rebuild. A withheld
//! unit counts as discarded for the units built from it.
//!
//! ## Owns
//! - The record's removal and refused-rebuild transitions
//! - The claim drop the discard cascades and a wave share
//! - `unit_withheld`, the one decision every text read surface asks
//!
//! ## Does not own
//! - The cascade SQL (`sqlite_distilled_unit` / `postgres_distilled_cascade`)
//! - The rebuild and its admission (`clio-write`)
//! - The snapshot projection (`distilled_revision`)
//!
//! ## Boundary
//!
//! Changes to when a distilled text is withheld should require changes here.
//! A new read surface that returns unit text should require a call to
//! `unit_withheld`, not a second rule.

use crate::content_read_errors::is_unreadable_content;
use crate::distilled_referrer_rows::SOURCE_REMOVED_OPERATION;
use crate::distilled_referrers::removed_detail;
use crate::distilled_revision::{projected_unit_id, snapshot_projection};
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};
use crate::store::Store;
use clio_types::{AmError, ErrorCode, MemoryItem};
use serde_json::Value;

/// The `source_ref` the hub-distillation job stamps on a unit's items.
const HUB_DISTILLED: &str = "hub_distilled";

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

/// True when `item` is a distilled unit revision that lost a source to a discard
/// and that no wave can rebuild, so its text must not be returned.
///
/// Answered from the item's snapshot, which syncs with it. A closed revision
/// keeps the snapshot it closed with, so it answers as the record does now.
///
/// # Errors
/// Storage failures.
pub fn unit_withheld(store: &dyn Store, bank: &str, item: &MemoryItem) -> Result<bool, AmError> {
    if item.source_ref.as_deref() != Some(HUB_DISTILLED) {
        return Ok(false);
    }
    let unit_id = projected_unit_id(item.snapshot.as_ref()).unwrap_or(&item.id);
    let current = match item.tx_until {
        Some(_) => store
            .get_distilled_unit(bank, unit_id)?
            .map(|record| snapshot_projection(&record)),
        None => None,
    };
    let Some(state) = current.as_ref().or(item.snapshot.as_ref()) else {
        return Ok(false);
    };
    match state.get("stale_reason").and_then(Value::as_str) {
        Some(STALE_SOURCE_REMOVED) => {
            let sources = state.get("neighbor_ids").and_then(Value::as_array);
            if sources.is_none_or(Vec::is_empty) || state.get("rebuild_refused").is_some() {
                return Ok(true);
            }
            match state.get("hub_id").and_then(Value::as_str) {
                Some(hub) => hub_gone(store, bank, hub, &item.id),
                None => Ok(false),
            }
        }
        Some(STALE_REVISION_REJECTED) => removed_since_revision(store, bank, unit_id),
        _ => Ok(false),
    }
}

/// A discarded or withheld hub: no wave rebuilds from it. A unit's id holds its
/// hub's id, so each step of the walk through withheld hubs is a shorter id,
/// and a snapshot naming itself cannot loop.
fn hub_gone(store: &dyn Store, bank: &str, hub: &str, unit: &str) -> Result<bool, AmError> {
    if store.get_item_identity(bank, hub)?.is_none() {
        return Ok(true);
    }
    if hub.len() >= unit.len() {
        return Ok(false);
    }
    match store.get_memory_item(bank, hub) {
        Ok(Some(item)) => unit_withheld(store, bank, &item),
        Ok(None) => Ok(false),
        Err(err) if is_unreadable_content(&err) => Ok(true),
        Err(err) => Err(err),
    }
}

/// Releases before this rule wrote `revision_rejected` over `source_removed`.
/// The audit trail still names the revision each removal hit; a row without
/// that number is read as hitting the current one.
fn removed_since_revision(store: &dyn Store, bank: &str, unit_id: &str) -> Result<bool, AmError> {
    let Some(record) = store.get_distilled_unit(bank, unit_id)? else {
        return Ok(false);
    };
    let trail = store.audit_trail(bank, unit_id)?;
    Ok(trail.events.iter().any(|event| {
        event.operation == SOURCE_REMOVED_OPERATION
            && event
                .detail
                .get("revision")
                .and_then(Value::as_u64)
                .is_none_or(|revision| revision == u64::from(record.revision))
    }))
}

#[cfg(test)]
#[path = "distilled_unit_removal_tests.rs"]
mod distilled_unit_removal_tests;
