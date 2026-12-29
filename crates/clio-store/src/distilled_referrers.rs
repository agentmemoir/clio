// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for naming every item built from a set of erased
//! items: the distilled-unit items, and the corrected copies of such an item.
//!
//! ## Owns
//! - The rule that ties each revision of a unit to the items it was built from:
//!   its edges, its evidence list, and the sources a discard removed from it
//! - The detail of the audit row that keeps such a removed source
//! - The rule that a unit whose record does not decode counts as built from every
//!   erased item, and a corrected copy as built from the item it replaces
//! - The walk from an erased item to the items built from it, and to the items
//!   built from those
//! - Which of them hold the text of a discarded item: all but its own corrections
//!
//! ## Does not own
//! - The reads of the rows (`distilled_referrer_rows`)
//! - The purge of the items found (`sqlite_erase_purge`,
//!   `postgres_erase::derived_purge`)
//! - The write of the edges (`distilled_source_guard`)
//!
//! ## Boundary
//!
//! Changes to what makes an item built from another one should normally require
//! changes here.
//!
//! Keep this module focused on finding the derived items of an erasure.

use crate::distilled_revision::revision_item_id;
use crate::distilled_unit::DistilledUnitRecord;
use std::collections::{BTreeMap, BTreeSet};

/// A source a discard removed from a unit, and the revision that was current then.
type RemovedSource = (String, Option<u32>);

/// Items by the item they were built from.
type Links = BTreeMap<String, Vec<String>>;

/// The rows of one bank that tie its items to the items they were built from.
#[derive(Default)]
pub(crate) struct UnitLinks {
    /// Each `HUB_DISTILL_EDGE_RELATIONSHIP` edge: the unit item, the quoted item.
    pub(crate) edges: Vec<(String, String)>,
    /// Every unit record that decodes.
    pub(crate) records: Vec<DistilledUnitRecord>,
    /// The unit id of every record that does not decode.
    pub(crate) unreadable: Vec<String>,
    /// Each `hub_distill_source_removed` audit row: the unit id, the detail. A
    /// discard takes the source out of the record, but the unit keeps its text.
    pub(crate) removed: Vec<(String, String)>,
    /// Each item stored as the correction of another: the copy, the item it
    /// replaces. A new revision of a unit is stored as one too.
    pub(crate) corrected: Vec<(String, String)>,
}

impl UnitLinks {
    /// The items built from one of `erased`, from such an item, and so on, in id
    /// order and without `erased`. Each revision of a unit counts for itself, see
    /// [`revision_sources`]. A link runs only from the quoted item to the unit, and
    /// from a corrected item to its copy, so an item that an erased unit quotes is
    /// not named.
    ///
    /// Nothing says what a unit was built from when its record does not decode, so
    /// it counts as built from any erased item, and its later revisions follow it as
    /// its copies.
    pub(crate) fn built_from(&self, erased: &[String]) -> Vec<String> {
        let (mut built, copies) = self.links(erased);
        for (prior, copies) in copies {
            built.entry(prior).or_default().extend(copies);
        }
        walk(built, erased)
    }

    /// The items that hold text of one of `discarded`: the units that quote it, and
    /// what is built from those by the rule of [`Self::built_from`]. A correction of
    /// a discarded item is not one, because its text was written to replace it.
    pub(crate) fn quoting(&self, discarded: &[String]) -> Vec<String> {
        let (built, _) = self.links(discarded);
        let mut found: BTreeSet<String> = discarded
            .iter()
            .filter_map(|id| built.get(id))
            .flatten()
            .cloned()
            .collect();
        let units: Vec<String> = found.iter().cloned().collect();
        found.extend(self.built_from(&units));
        found.into_iter().collect()
    }

    /// The units built from each item, and the corrected copies of each item that
    /// are no revision of a unit. A unit with an unreadable record counts as built
    /// from the first of `items`.
    fn links(&self, items: &[String]) -> (Links, Links) {
        let mut built = Links::new();
        for (unit, source) in &self.edges {
            built.entry(source.clone()).or_default().push(unit.clone());
        }
        let mut removed: BTreeMap<&str, Vec<RemovedSource>> = BTreeMap::new();
        for (unit, detail) in &self.removed {
            removed
                .entry(unit)
                .or_default()
                .extend(removed_source(detail));
        }
        let mut revisions = BTreeSet::new();
        for record in &self.records {
            let removed = removed.remove(record.item_id.as_str()).unwrap_or_default();
            for revision in 1..=record.revision {
                let unit = revision_item_id(&record.item_id, revision);
                revisions.insert(unit.clone());
                for source in revision_sources(record, revision, &removed) {
                    built.entry(source).or_default().push(unit.clone());
                }
            }
        }
        let mut copies = Links::new();
        for (copy, prior) in &self.corrected {
            if !revisions.contains(copy) {
                copies.entry(prior.clone()).or_default().push(copy.clone());
            }
        }
        if let Some(any) = items.first() {
            built
                .entry(any.clone())
                .or_default()
                .extend(self.unreadable.iter().cloned());
        }
        (built, copies)
    }
}

/// Every item `built` leads to from `items`, in id order and without `items`.
fn walk(mut built: Links, items: &[String]) -> Vec<String> {
    let mut seen: BTreeSet<String> = items.iter().cloned().collect();
    let mut next = items.to_vec();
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

/// The items the text of one revision of a unit can quote.
///
/// The hub is in the text of every revision. The evidence list of the revision
/// names its sources, the claim set names those of the current revision, and a
/// discard took its source out of the list of the revision that was current then.
/// A revision without a list can quote any source the unit ever had.
fn revision_sources(
    record: &DistilledUnitRecord,
    revision: u32,
    removed: &[RemovedSource],
) -> BTreeSet<String> {
    let own = record
        .evidence
        .iter()
        .find(|list| list.revision == revision);
    let lists = own.map_or(record.evidence.as_slice(), std::slice::from_ref);
    let entries = lists.iter().flat_map(|list| &list.entries);
    let mut sources: BTreeSet<String> = entries.map(|entry| entry.source_id.clone()).collect();
    sources.insert(record.hub_id.clone());
    if own.is_none() || revision == record.revision {
        sources.extend(record.claim_ids());
    }
    for (source, at) in removed {
        if own.is_none() || at.is_none_or(|at| at == revision) {
            sources.insert(source.clone());
        }
    }
    sources
}

/// The detail of the `hub_distill_source_removed` audit row for a discard that
/// removed `removed_id` from `record`. Ids and counts only.
pub(crate) fn removed_detail(
    record: &DistilledUnitRecord,
    removed_id: &str,
    claim_before: usize,
) -> String {
    serde_json::json!({
        "removed_id": removed_id,
        "revision": record.revision,
        "claim_before": claim_before,
        "claim_after": record.claim_ids().len(),
    })
    .to_string()
}

/// The source a [`removed_detail`] names. Clio 0.3.2 stored no revision: the
/// source then counts for every revision, because the time of the row does not
/// prove which one was current.
fn removed_source(detail: &str) -> Option<RemovedSource> {
    let detail: serde_json::Value = serde_json::from_str(detail).ok()?;
    let id = detail.get("removed_id")?.as_str()?.to_owned();
    let revision = detail.get("revision").and_then(serde_json::Value::as_u64);
    Some((id, revision.and_then(|n| u32::try_from(n).ok())))
}

#[cfg(test)]
mod tests {
    use super::{UnitLinks, removed_detail};
    use crate::distilled_evidence::EvidenceEntry;
    use crate::distilled_unit::DistilledUnitRecord;

    fn pair(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    fn built_from(links: &UnitLinks, erased: &str) -> Vec<String> {
        links.built_from(&[erased.to_owned()])
    }

    #[test]
    fn edges_are_followed_from_the_quoted_item_to_the_unit_only() {
        let edges = || UnitLinks {
            edges: vec![pair("u1", "a"), pair("u1", "b"), pair("u2", "u1")],
            ..UnitLinks::default()
        };
        assert_eq!(built_from(&edges(), "a"), ["u1", "u2"]);
        assert_eq!(built_from(&edges(), "u1"), ["u2"]);
        assert_eq!(built_from(&edges(), "u2"), [""; 0]);
    }

    #[test]
    fn units_that_quote_each_other_end_the_walk() {
        let links = UnitLinks {
            edges: vec![pair("u1", "u2"), pair("u2", "u1"), pair("u1", "a")],
            ..UnitLinks::default()
        };
        assert_eq!(built_from(&links, "a"), ["u1", "u2"]);
    }

    #[test]
    fn a_corrected_copy_follows_the_item_it_replaces() {
        let links = || UnitLinks {
            edges: vec![pair("u", "a")],
            corrected: vec![pair("copy", "u"), pair("again", "copy"), pair("x", "y")],
            ..UnitLinks::default()
        };
        assert_eq!(built_from(&links(), "a"), ["again", "copy", "u"]);
        assert_eq!(built_from(&links(), "copy"), ["again"]);
    }

    #[test]
    fn a_correction_of_a_discarded_item_does_not_quote_it() {
        let links = UnitLinks {
            edges: vec![pair("u", "a")],
            corrected: vec![pair("a2", "a"), pair("copy", "u"), pair("again", "copy")],
            ..UnitLinks::default()
        };
        let quoting =
            |ids: &[&str]| links.quoting(&ids.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(quoting(&["a"]), ["again", "copy", "u"]);
        assert_eq!(quoting(&["a", "u"]), ["again", "copy", "u"]);
        assert_eq!(quoting(&["u"]), [""; 0]);
        assert_eq!(quoting(&[]), [""; 0]);
    }

    #[test]
    fn a_unit_with_an_unreadable_record_goes_with_every_erased_item() {
        let links = || UnitLinks {
            unreadable: vec!["u".to_owned()],
            corrected: vec![pair("u:v2", "u")],
            ..UnitLinks::default()
        };
        assert_eq!(built_from(&links(), "any"), ["u", "u:v2"]);
        assert_eq!(links().built_from(&[]), [""; 0]);
    }

    /// A unit at revision 3. Revision 1 has an evidence list only when `listed`.
    fn unit_at_three(listed: bool) -> DistilledUnitRecord {
        let stamp = "2026-01-01T00:00:00Z";
        let mut unit = DistilledUnitRecord::new("b", "u", "hub", [], "hub_distilled", stamp);
        for source in ["first", "second", "third"] {
            if listed || source != "first" {
                let entry = EvidenceEntry::new(source, None::<String>).unwrap();
                unit.record_evidence(vec![entry], stamp);
            }
            unit.revision += 1;
        }
        unit.revision = 3;
        unit.source_ids = vec!["claimed".to_owned()];
        unit
    }

    fn revisions_of(unit: DistilledUnitRecord, removed: &str, erased: &str) -> Vec<String> {
        let links = UnitLinks {
            records: vec![unit],
            removed: vec![pair("u", removed)],
            corrected: vec![pair("u:v2", "u"), pair("u:v3", "u:v2")],
            ..UnitLinks::default()
        };
        built_from(&links, erased)
    }

    #[test]
    fn each_revision_counts_for_its_own_sources() {
        let mut at_two = unit_at_three(true);
        at_two.revision = 2;
        let removed = removed_detail(&at_two, "removed", 3);
        for (source, expected) in [
            ("hub", vec!["u", "u:v2", "u:v3"]),
            ("first", vec!["u"]),
            ("second", vec!["u:v2"]),
            ("removed", vec!["u:v2"]),
            ("third", vec!["u:v3"]),
            ("claimed", vec!["u:v3"]),
            ("other", vec![]),
        ] {
            let found = revisions_of(unit_at_three(true), &removed, source);
            assert_eq!(found, expected, "{source}");
        }
    }

    #[test]
    fn a_revision_without_an_evidence_list_counts_for_every_source() {
        let removed = removed_detail(&unit_at_three(false), "removed", 3);
        for (source, expected) in [
            ("second", vec!["u", "u:v2"]),
            ("third", vec!["u", "u:v3"]),
            ("claimed", vec!["u", "u:v3"]),
            ("removed", vec!["u", "u:v3"]),
        ] {
            let found = revisions_of(unit_at_three(false), &removed, source);
            assert_eq!(found, expected, "{source}");
        }
    }

    #[test]
    fn a_removed_source_without_a_revision_counts_for_every_revision() {
        let found = revisions_of(unit_at_three(true), r#"{"removed_id":"x"}"#, "x");
        assert_eq!(found, ["u", "u:v2", "u:v3"]);
    }
}
