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
//! discarded, no source is left, or admission refused the rebuild.
//!
//! ## Owns
//! - The record's removal and refused-rebuild transitions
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

use crate::distilled_referrer_rows::SOURCE_REMOVED_OPERATION;
use crate::distilled_revision::{projected_unit_id, snapshot_projection};
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};
use crate::store::Store;
use clio_types::{AmError, MemoryItem};
use serde_json::Value;

/// The `source_ref` the hub-distillation job stamps on a unit's items.
const HUB_DISTILLED: &str = "hub_distilled";

impl DistilledUnitRecord {
    /// A discard removed a claimed source. A refusal already recorded for an
    /// earlier removal stays: the text still quotes what that removal withdrew.
    pub(crate) fn mark_source_removed(&mut self, at: &str) {
        if self.stale_reason.as_deref() != Some(STALE_SOURCE_REMOVED) {
            self.stale_detail = None;
        }
        self.stale_reason = Some(STALE_SOURCE_REMOVED.to_owned());
        self.stale_at = Some(at.to_owned());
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
                Some(hub) => Ok(store.get_item_identity(bank, hub)?.is_none()),
                None => Ok(false),
            }
        }
        Some(STALE_REVISION_REJECTED) => removed_since_revision(store, bank, unit_id),
        _ => Ok(false),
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
