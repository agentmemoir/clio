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

#[cfg(test)]
mod tests {
    use super::UnitLinks;
    use crate::distilled_evidence::EvidenceEntry;
    use crate::distilled_unit::DistilledUnitRecord;

    fn pair(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    fn built_from(links: UnitLinks, erased: &str) -> Vec<String> {
        links.built_from(&[erased.to_owned()])
    }

    #[test]
    fn edges_are_followed_from_the_quoted_item_to_the_unit_only() {
        let edges = || UnitLinks {
            edges: vec![pair("u1", "a"), pair("u1", "b"), pair("u2", "u1")],
            records: Vec::new(),
            removed: Vec::new(),
        };
        assert_eq!(built_from(edges(), "a"), ["u1", "u2"]);
        assert_eq!(built_from(edges(), "u1"), ["u2"]);
        assert_eq!(built_from(edges(), "u2"), [""; 0]);
    }

    #[test]
    fn units_that_quote_each_other_end_the_walk() {
        let links = UnitLinks {
            edges: vec![pair("u1", "u2"), pair("u2", "u1"), pair("u1", "a")],
            records: Vec::new(),
            removed: Vec::new(),
        };
        assert_eq!(built_from(links, "a"), ["u1", "u2"]);
    }

    #[test]
    fn a_record_names_every_revision_for_each_source_it_ever_had() {
        for source in ["hub", "current", "former", "discarded"] {
            let mut unit = DistilledUnitRecord::new(
                "b",
                "u",
                "hub",
                ["current".to_owned()],
                "hub_distilled",
                "2026-01-01T00:00:00Z",
            );
            let entry = EvidenceEntry::new("former", None::<String>).unwrap();
            unit.record_evidence(vec![entry], "2026-01-01T00:00:00Z");
            unit.revision = 2;
            let links = UnitLinks {
                edges: Vec::new(),
                records: vec![unit],
                removed: vec![pair("u", r#"{"removed_id":"discarded"}"#)],
            };
            assert_eq!(built_from(links, source), ["u", "u:v2"], "{source}");
        }
    }
}
