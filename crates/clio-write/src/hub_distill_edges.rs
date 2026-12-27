// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `hub_distill` wave's write-outcome
//! helpers: the audit row of a distilled unit's cross-reference edges, the
//! optional post-distill cluster-edge prune, and the per-item
//! anonymized-derivative audit row.
//!
//! ## Owns
//! - `HubDistillEngine::audit_cross_reference`, `prune_cluster`, `audit`
//!
//! ## Does not own
//! - The distill pipeline and wave envelope (`hub_distill`)
//! - Scans (`hub_distill_scan`) and reconcile decisions (`hub_distill_reconcile`)
//! - Assoc-edge storage, the cross-reference edges included (`clio-store`)
//!
//! ## Boundary
//!
//! Changes to what a distilled unit writes about its outcome should normally
//! require changes here. Changes to when a wave runs should not require
//! changes here.
//!
//! Keep this module focused on the distill write-outcome helpers.
//!
//! Split out of `hub_distill.rs` to keep that file inside the 450-line limit.

use super::HubDistillEngine;
use clio_store::{AssocKind, DistilledUnitRecord};
use clio_types::{AmError, MemoryItem, OpContext};

impl HubDistillEngine {
    /// Record the PII-safe audit row of the edges that the store wrote with the
    /// current revision of a distilled unit.
    pub(super) fn audit_cross_reference(
        &self,
        record: &DistilledUnitRecord,
        ctx: &OpContext,
    ) -> Result<(), AmError> {
        let item_id = record.current_revision_item_id();
        let mut endpoints = record.claim_ids();
        endpoints.remove(&item_id);
        self.store.record_assoc_audit(
            &record.bank_id,
            "hub_distill_cross_ref",
            Some(&item_id),
            ctx.actor.as_str(),
            &serde_json::json!({"hub_id": record.hub_id, "endpoints": endpoints.len()}),
        )
    }

    /// Delete the cluster's co-activation edges after a successful distill
    /// (the optional prune), and record the audit row.
    pub(super) fn prune_cluster(
        &self,
        bank: &str,
        hub_id: &str,
        ctx: &OpContext,
    ) -> Result<(), AmError> {
        let mut pruned = 0_u64;
        for edge in self.store.list_assoc_edges(bank, Some(hub_id))? {
            if edge.assoc_kind == AssocKind::Coactivation
                && self.store.delete_assoc_edge(bank, &edge.id)?
            {
                pruned += 1;
            }
        }
        self.store.record_assoc_audit(
            bank,
            "hub_distill_prune",
            Some(hub_id),
            ctx.actor.as_str(),
            &serde_json::json!({"hub_id": hub_id, "pruned_edges": pruned}),
        )
    }

    /// The per-item anonymized-derivative determination audit row: ids and
    /// counts only, and a failed write propagates so the distill surfaces an
    /// error instead of silently omitting the decision record.
    pub(super) fn audit(
        &self,
        bank: &str,
        hub_id: &str,
        item_id: &str,
        neighbors: &[MemoryItem],
        admitted: bool,
        ctx: &OpContext,
    ) -> Result<(), AmError> {
        let detail = serde_json::json!({
            "hub_id": hub_id,
            "item_id": item_id,
            "admitted": admitted,
            "neighbor_count": neighbors.len(),
            "derived": true,
        });
        self.store.record_assoc_audit(
            bank,
            "hub_distill",
            Some(item_id),
            ctx.actor.as_str(),
            &detail,
        )
    }
}

#[cfg(test)]
#[path = "hub_distill_edges_tests.rs"]
mod hub_distill_edges_tests;
