// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for naming every distilled-unit item built from a
//! set of erased items.
//!
//! ## Owns
//! - The rule that ties a unit to the items it was built from: its edges, its
//!   record, and the sources a discard removed from the record
//! - The walk from an erased item to the units built from it, and to the units
//!   built from those
//!
//! ## Does not own
//! - The reads of the rows and the purge of the items found
//!   (`sqlite_erase_purge`, `postgres_erase::derived_purge`)
//! - The write of the edges (`distilled_source_guard`)
//!
//! ## Boundary
//!
//! Changes to what makes a unit built from an item should normally require
//! changes here.
//!
//! Keep this module focused on finding the units of an erasure.

use crate::distilled_revision::revision_item_id;
use crate::distilled_unit::DistilledUnitRecord;
use std::collections::{BTreeMap, BTreeSet};

/// The rows of one bank that tie its units to the items they were built from.
pub(crate) struct UnitLinks {
    /// Each `HUB_DISTILL_EDGE_RELATIONSHIP` edge: the unit item, the quoted item.
    pub(crate) edges: Vec<(String, String)>,
    /// Every unit record.
    pub(crate) records: Vec<DistilledUnitRecord>,
    /// Each `hub_distill_source_removed` audit row: the unit id, the detail. A
    /// discard takes the source out of the record, but the unit keeps its text.
    pub(crate) removed: Vec<(String, String)>,
}

impl UnitLinks {
    /// The unit items built from one of `erased`, from such a unit, and so on, in
    /// id order and without `erased`. A record counts for every revision of its
    /// unit, because an edge or an evidence list of an old one can be missing. A
    /// link runs only from the quoted item to the unit, so an item that an erased
    /// unit quotes is not named.
    pub(crate) fn built_from(self, erased: &[String]) -> Vec<String> {
        let mut built: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (unit, source) in self.edges {
            built.entry(source).or_default().push(unit);
        }
        let mut removed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (unit, detail) in self.removed {
            removed.entry(unit).or_default().extend(removed_id(&detail));
        }
        for record in self.records {
            let mut sources = record.claim_ids();
            let evidence = record.evidence.iter().flat_map(|list| &list.entries);
            sources.extend(evidence.map(|entry| entry.source_id.clone()));
            sources.extend(removed.remove(&record.item_id).unwrap_or_default());
            for source in sources {
                let revisions = 1..=record.revision;
                built
                    .entry(source)
                    .or_default()
                    .extend(revisions.map(|n| revision_item_id(&record.item_id, n)));
            }
        }
        let mut seen: BTreeSet<String> = erased.iter().cloned().collect();
        let mut next = erased.to_vec();
        let mut found = Vec::new();
        while let Some(id) = next.pop() {
            for unit in built.remove(&id).unwrap_or_default() {
                if seen.insert(unit.clone()) {
                    found.push(unit.clone());
                    next.push(unit);
                }
            }
        }
        found.sort();
        found
    }
}

/// The source a `hub_distill_source_removed` audit detail names.
fn removed_id(detail: &str) -> Option<String> {
    let detail: serde_json::Value = serde_json::from_str(detail).ok()?;
    Some(detail.get("removed_id")?.as_str()?.to_owned())
}
