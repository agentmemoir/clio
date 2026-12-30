// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the correction chain of one item: which rows
//! belong to it and what each one reports.
//!
//! ## Owns
//! - The version shape both backends answer, and how a version ended
//! - The walk over `corrects_item_id` and `superseded_by_id` in both directions
//! - The order of a chain, also for the audit trail
//! - The text a version reports
//!
//! ## Does not own
//! - Backend SQL (see `sqlite_history_item` and `postgres_history_item`)
//! - Point-in-time filtering (the `temporal_history` façade)
//!
//! ## Boundary
//!
//! Changes to what a chain or a version is should normally require changes
//! here. Changes to one backend's SQL should not.
//!
//! Keep this module focused on the chain of one item.

use std::collections::{BTreeMap, BTreeSet};

use crate::audit_model::ItemRevision;
use crate::dek::DekProvider;
use crate::item_persist::open_dual;
use clio_types::AmError;
use serde::Serialize;

#[path = "postgres_history_item.rs"]
mod postgres_history_item;
#[path = "sqlite_history_item.rs"]
mod sqlite_history_item;

pub(crate) use postgres_history_item::links as postgres_links;
pub(crate) use sqlite_history_item::links as sqlite_links;

/// How one version of an item ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemEnd {
    /// A later version corrects it.
    Corrected,
    /// Its validity was closed without a correcting version.
    Invalidated,
    /// It was discarded.
    Discarded,
    /// Still current.
    Current,
}

/// One version of the correction chain of an item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemVersion {
    /// Item id of this version.
    pub item_id: String,
    /// The gist, else the snapshot as JSON; `None` once erased, and for a
    /// withheld distilled unit.
    pub text: Option<String>,
    /// Valid-time start.
    pub valid_from: String,
    /// Valid-time end (`None` = open).
    pub valid_until: Option<String>,
    /// Transaction-time start: when the version was recorded.
    pub recorded_at: String,
    /// How the version ended.
    pub ended: ItemEnd,
}

/// The chain pointers of one item row.
pub(crate) struct ItemLink {
    pub(crate) id: String,
    pub(crate) corrects: Option<String>,
    pub(crate) superseded_by: Option<String>,
}

/// One chain member as stored.
pub(crate) struct VersionRow {
    pub(crate) id: String,
    pub(crate) valid_from: String,
    pub(crate) valid_until: Option<String>,
    pub(crate) tx_from: String,
    pub(crate) tx_until: Option<String>,
    pub(crate) discarded: bool,
    /// The sealed content; `None` for an erased row.
    pub(crate) content: Option<String>,
}

/// Every id that a chain pointer joins to `anchor`, in either direction, so
/// each member of a chain answers the same set.
pub(crate) fn chain_ids(anchor: &str, links: &[ItemLink]) -> BTreeSet<String> {
    let mut found = BTreeSet::from([anchor.to_owned()]);
    let mut pending = vec![anchor.to_owned()];
    while let Some(id) = pending.pop() {
        for link in links {
            let pointers = [&link.corrects, &link.superseded_by];
            let neighbours = if link.id == id {
                pointers.into_iter().flatten().collect()
            } else if pointers.into_iter().flatten().any(|to| *to == id) {
                vec![&link.id]
            } else {
                Vec::new()
            };
            for next in neighbours {
                if found.insert(next.clone()) {
                    pending.push(next.clone());
                }
            }
        }
    }
    found
}

/// The id, record time, and closing time of one chain member.
type Stamp<T> = fn(&T) -> (&str, &str, Option<&str>);

/// The members of one chain, oldest first: a version precedes the one that
/// corrects or replaces it. Stamps are whole seconds and the caller may set
/// them, so they order only versions that no pointer orders.
fn chain_order<T>(mut rows: Vec<T>, links: &[ItemLink], stamp: Stamp<T>) -> Vec<T> {
    // An open row sorts after a closed one recorded in the same instant.
    rows.sort_by(|a, b| {
        let ((a_id, a_from, a_until), (b_id, b_from, b_until)) = (stamp(a), stamp(b));
        (a_from, a_until.is_none(), a_until, a_id).cmp(&(b_from, b_until.is_none(), b_until, b_id))
    });
    // (older, newer), as positions in the stamp order.
    let at: BTreeMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(position, row)| (stamp(row).0, position))
        .collect();
    let edges: BTreeSet<(usize, usize)> = links
        .iter()
        .flat_map(|link| {
            let corrects = link.corrects.as_deref().map(|old| (old, link.id.as_str()));
            let replaced_by = link.superseded_by.as_deref();
            let replaced_by = replaced_by.map(|new| (link.id.as_str(), new));
            corrects.into_iter().chain(replaced_by)
        })
        .filter_map(|(old, new)| Some((*at.get(old)?, *at.get(new)?)))
        .collect();
    let mut waiting = vec![0_usize; rows.len()];
    for &(_, new) in &edges {
        waiting[new] += 1;
    }
    let mut left: BTreeSet<usize> = (0..rows.len()).collect();
    let mut order = Vec::with_capacity(rows.len());
    // The earliest stamp with nothing before it; pointers that form a cycle
    // fall back to the stamps.
    while let Some(next) = left
        .iter()
        .copied()
        .find(|&position| waiting[position] == 0)
        .or_else(|| left.first().copied())
    {
        left.remove(&next);
        order.push(next);
        for &(_, new) in edges.range((next, 0)..=(next, usize::MAX)) {
            waiting[new] = waiting[new].saturating_sub(1);
        }
    }
    let mut slots: Vec<Option<T>> = rows.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|position| slots[position].take())
        .collect()
}

/// The revisions of a trail in chain order, and every id of the chain in that
/// order. An id that a pointer names and no row has comes last, so its events
/// are still read.
pub(crate) fn order_trail(
    revisions: Vec<ItemRevision>,
    chain: BTreeSet<String>,
    links: &[ItemLink],
) -> (Vec<ItemRevision>, Vec<String>) {
    let revisions = chain_order(revisions, links, |r| {
        (&r.item_id, &r.tx_from, r.tx_until.as_deref())
    });
    let mut ids: Vec<String> = revisions.iter().map(|r| r.item_id.clone()).collect();
    let absent: Vec<String> = chain.into_iter().filter(|id| !ids.contains(id)).collect();
    ids.extend(absent);
    (revisions, ids)
}

/// Open the members of one chain, in chain order.
///
/// # Errors
/// A sealed body that is not erased and cannot be opened.
pub(crate) fn versions(
    kms: &dyn DekProvider,
    rows: Vec<VersionRow>,
    links: &[ItemLink],
) -> Result<Vec<ItemVersion>, AmError> {
    let rows = chain_order(rows, links, |row| {
        (&row.id, &row.tx_from, row.tx_until.as_deref())
    });
    rows.into_iter()
        .map(|row| {
            let corrected = links
                .iter()
                .any(|link| link.corrects.as_deref() == Some(row.id.as_str()));
            let ended = if corrected {
                ItemEnd::Corrected
            } else if row.discarded {
                ItemEnd::Discarded
            } else if row.tx_until.is_some() {
                ItemEnd::Invalidated
            } else {
                ItemEnd::Current
            };
            let text = match row.content.filter(|sealed| !sealed.is_empty()) {
                Some(sealed) => {
                    let dual = open_dual(kms, &row.id, &sealed)?;
                    dual.gist
                        .filter(|gist| !gist.trim().is_empty())
                        .or_else(|| dual.snapshot.map(|snapshot| snapshot.to_string()))
                }
                None => None,
            };
            Ok(ItemVersion {
                item_id: row.id,
                text,
                valid_from: row.valid_from,
                valid_until: row.valid_until,
                recorded_at: row.tx_from,
                ended,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "history_item_tests.rs"]
mod history_item_tests;
