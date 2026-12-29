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

use std::collections::BTreeSet;

use crate::dek::DekProvider;
use crate::item_persist::open_dual;
use clio_types::AmError;
use serde::Serialize;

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
    /// The gist, else the snapshot as JSON; `None` once erased.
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

/// Open and order the members of one chain, oldest recorded first.
///
/// # Errors
/// A sealed body that is not erased and cannot be opened.
pub(crate) fn versions(
    kms: &dyn DekProvider,
    mut rows: Vec<VersionRow>,
    links: &[ItemLink],
) -> Result<Vec<ItemVersion>, AmError> {
    // An open row sorts after a closed one recorded in the same instant.
    rows.sort_by(|a, b| {
        (&a.tx_from, a.tx_until.is_none(), &a.tx_until, &a.id).cmp(&(
            &b.tx_from,
            b.tx_until.is_none(),
            &b.tx_until,
            &b.id,
        ))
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
