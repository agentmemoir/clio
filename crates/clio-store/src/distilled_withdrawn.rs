// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for which stored items quote text that a discard
//! withdrew, answered from each revision itself and never from a unit's current
//! record.
//!
//! A unit copies its hub and sources word for word. An item quotes withdrawn
//! text when it is discarded, when it is a unit revision whose snapshot records
//! a removal, or when its snapshot names a hub or source that does. A replaced
//! revision keeps the snapshot it closed with, so a later rebuild does not
//! clear it. A current revision that quotes such text is only stale while a
//! wave can rebuild it. It is withheld when none can: admission refused, its
//! hub is out of use, or it names no source a rebuild could still use.
//!
//! ## Owns
//! - `unit_withheld`, the one decision every text read surface asks
//! - `SourceUse`, what a wave may do with an item a unit names
//!
//! ## Does not own
//! - The record's stale transitions (`distilled_unit_removal`)
//! - The snapshot projection (`distilled_revision`)
//! - The rebuild and its admission (`clio-write`)
//!
//! ## Boundary
//!
//! Changes to when a distilled text is withheld or copied should require changes
//! here. A new read surface that returns unit text should require a call to
//! `unit_withheld`, not a second rule.

use crate::content_read_errors::is_unreadable_content;
use crate::distilled_referrer_rows::SOURCE_REMOVED_OPERATION;
use crate::distilled_revision::{projected_unit_id, revision_item_id};
use crate::distilled_unit::{STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};
use crate::store::Store;
use clio_types::{AmError, MemoryItem};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

/// The `source_ref` the hub-distillation job stamps on a unit's items.
pub(crate) const HUB_DISTILLED: &str = "hub_distilled";

/// The `source_ref` of a row a correction or update wrote in place of a unit.
/// Its text is the caller's, so it is no unit; it keeps its origin, so it is no
/// value of the unit's slot either.
pub(crate) const HUB_DISTILLED_CORRECTION: &str = "hub_distilled_correction";

/// The `source_ref` of the row that replaces one marked `prior`: `own`, unless
/// the replaced row came from a unit.
pub(crate) fn replacement_source_ref<'a>(
    prior: Option<&str>,
    own: Option<&'a str>,
) -> Option<&'a str> {
    match prior {
        Some(HUB_DISTILLED | HUB_DISTILLED_CORRECTION) => Some(HUB_DISTILLED_CORRECTION),
        _ => own,
    }
}

/// What a wave may do with an item a unit names as hub or source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceUse {
    /// Its text may be copied.
    Usable,
    /// It quotes withdrawn text until its own unit is rebuilt: not copied, and
    /// not yet lost.
    Waiting,
    /// Discarded, or quoting withdrawn text for good: a unit naming it has lost
    /// it.
    Lost,
}

impl SourceUse {
    /// [`Walks::use_of`] for a single question.
    ///
    /// # Errors
    /// Storage failures.
    pub fn of(store: &dyn Store, bank: &str, item: &MemoryItem) -> Result<Self, AmError> {
        Walks::default().use_of(store, bank, item)
    }
}

/// What the walks of a wave have read, so the wave reads each item once. The
/// wave clears it when it starts and after each of its writes, and calls
/// [`Walks::refresh`] before each run of questions, so a discard or an erasure by
/// another writer is read by the next run.
#[derive(Default)]
pub struct Walks(Mutex<HashMap<String, (i64, Read)>>);

/// The nodes read so far, none for an item that could not be read.
type Read = HashMap<String, Option<Node>>;

impl Walks {
    /// Forget everything read.
    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Drop what was read of `bank` if it records a discard or an erasure since.
    ///
    /// # Errors
    /// Storage failures.
    pub fn refresh(&self, store: &dyn Store, bank: &str) -> Result<(), AmError> {
        let count = store.memtree_erasures(bank, &[])?.count;
        let mut banks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (seen, read) = banks.entry(bank.to_owned()).or_default();
        if *seen != count {
            read.clear();
            *seen = count;
        }
        Ok(())
    }

    /// What a wave may do with `item`, named by a unit as its hub or a source.
    ///
    /// # Errors
    /// Storage failures.
    pub fn use_of(
        &self,
        store: &dyn Store,
        bank: &str,
        item: &MemoryItem,
    ) -> Result<SourceUse, AmError> {
        let mut banks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, read) = banks.entry(bank.to_owned()).or_default();
        let id = item.id.as_str();
        let first = if let Some(Some(held)) = read.get(id) {
            held.clone()
        } else {
            let discarded = store.get_item_identity(bank, id)?.is_none();
            let first = node(store, bank, item, discarded)?;
            read.insert(id.to_owned(), Some(first.clone()));
            first
        };
        let nodes = walk(store, bank, id, first, read)?;
        let quoting = quoting_withdrawn(&nodes);
        Ok(if !quoting.contains(id) {
            SourceUse::Usable
        } else if rebuildable(&nodes, &quoting).contains(id) {
            SourceUse::Waiting
        } else {
            SourceUse::Lost
        })
    }
}

/// One stored revision, as far as the rule reads it.
#[derive(Clone)]
struct Node {
    discarded: bool,
    replaced: bool,
    /// Set when the snapshot records a removal; true when a rebuild was refused.
    removal: Option<bool>,
    hub: Option<String>,
    sources: Vec<String>,
}

/// An item and every item it quotes, directly or through other units.
type Nodes = BTreeMap<String, Node>;

/// True when `item` is a distilled unit revision whose text must not be
/// returned: a replaced revision that quotes withdrawn text, or a current one
/// that does and that no wave can rebuild.
///
/// Answered from snapshots, which sync with their items.
///
/// # Errors
/// Storage failures.
pub fn unit_withheld(store: &dyn Store, bank: &str, item: &MemoryItem) -> Result<bool, AmError> {
    if item.source_ref.as_deref() != Some(HUB_DISTILLED) {
        return Ok(false);
    }
    // The item's own discard is the discard's to answer: it still reads by id.
    let first = node(store, bank, item, false)?;
    // The common case, decided without opening what it quotes: no removal is
    // recorded, and it quotes no unit and no discarded item.
    let quoted: Vec<String> = first.hub.iter().chain(&first.sources).cloned().collect();
    if first.removal.is_none() && store.quotes_no_unit_or_discarded(bank, &quoted)? {
        return Ok(false);
    }
    // The next most common, decided without walking further.
    if item.tx_until.is_none() && plainly_rebuildable(store, bank, &first)? {
        return Ok(false);
    }
    let nodes = walk(store, bank, &item.id, first, &mut Read::new())?;
    let quoting = quoting_withdrawn(&nodes);
    let id = item.id.as_str();
    Ok(quoting.contains(id)
        && (item.tx_until.is_some() || !rebuildable(&nodes, &quoting).contains(id)))
}

/// A current revision that was not refused, over a hub and at least one source
/// that are not units and are in use: a wave can rebuild it.
fn plainly_rebuildable(store: &dyn Store, bank: &str, node: &Node) -> Result<bool, AmError> {
    let plain = |id: &String| -> Result<bool, AmError> {
        Ok(load(store, bank, id)?
            .is_some_and(|found| found.source_ref.as_deref() != Some(HUB_DISTILLED))
            && store.get_item_identity(bank, id)?.is_some())
    };
    let Some(hub) = &node.hub else {
        return Ok(false);
    };
    if node.removal == Some(true) || !plain(hub)? {
        return Ok(false);
    }
    for source in &node.sources {
        if plain(source)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn node(
    store: &dyn Store,
    bank: &str,
    item: &MemoryItem,
    discarded: bool,
) -> Result<Node, AmError> {
    let snapshot = item
        .snapshot
        .as_ref()
        .filter(|_| item.source_ref.as_deref() == Some(HUB_DISTILLED));
    let field = |key: &str| snapshot.and_then(|state| state.get(key));
    let removal = match field("stale_reason").and_then(Value::as_str) {
        Some(STALE_SOURCE_REMOVED) => Some(field("rebuild_refused").is_some()),
        Some(STALE_REVISION_REJECTED) => removal_on_trail(store, bank, item)?.then_some(true),
        _ => None,
    };
    let sources = field("neighbor_ids").and_then(Value::as_array);
    Ok(Node {
        discarded,
        replaced: item.tx_until.is_some(),
        removal,
        hub: field("hub_id").and_then(Value::as_str).map(str::to_owned),
        sources: sources
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect(),
    })
}

/// The stored item, or none for one that is absent or can no longer be read.
fn load(store: &dyn Store, bank: &str, id: &str) -> Result<Option<MemoryItem>, AmError> {
    match store.get_memory_item(bank, id) {
        Err(err) if is_unreadable_content(&err) => Ok(None),
        found => found,
    }
}

fn walk(
    store: &dyn Store,
    bank: &str,
    root: &str,
    first: Node,
    read: &mut Read,
) -> Result<Nodes, AmError> {
    let mut queue: Vec<String> = first.hub.iter().chain(&first.sources).cloned().collect();
    // Each id is visited once, so items naming each other end the walk.
    let mut seen = BTreeSet::from([root.to_owned()]);
    let mut nodes = BTreeMap::from([(root.to_owned(), first)]);
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if !read.contains_key(&id) {
            let next = match load(store, bank, &id)? {
                Some(item) => {
                    let discarded = store.get_item_identity(bank, &id)?.is_none();
                    Some(node(store, bank, &item, discarded)?)
                }
                None => None,
            };
            read.insert(id.clone(), next);
        }
        let Some(next) = read.get(&id).cloned().flatten() else {
            continue;
        };
        queue.extend(next.hub.iter().chain(&next.sources).cloned());
        nodes.insert(id, next);
    }
    Ok(nodes)
}

/// Add every node that `joins` the set until none is left to add.
fn grow<'a>(
    set: &mut BTreeSet<&'a str>,
    nodes: &'a Nodes,
    joins: impl Fn(&BTreeSet<&str>, &Node) -> bool,
) {
    loop {
        let more: Vec<&str> = nodes
            .iter()
            .filter(|(id, node)| !set.contains(id.as_str()) && joins(set, node))
            .map(|(id, _)| id.as_str())
            .collect();
        if more.is_empty() {
            return;
        }
        set.extend(more);
    }
}

fn quoting_withdrawn(nodes: &Nodes) -> BTreeSet<&str> {
    let mut quoting: BTreeSet<&str> = nodes
        .iter()
        .filter(|(_, node)| node.discarded || node.removal.is_some())
        .map(|(id, _)| id.as_str())
        .collect();
    grow(&mut quoting, nodes, |quoting, node| {
        let mut named = node.hub.iter().chain(&node.sources);
        named.any(|id| quoting.contains(id.as_str()))
    });
    quoting
}

/// The clean items, and the current revisions a wave can rebuild from them.
/// Grown from the clean ones, so units that only name each other never count.
fn rebuildable<'a>(nodes: &'a Nodes, quoting: &BTreeSet<&str>) -> BTreeSet<&'a str> {
    let mut usable: BTreeSet<&str> = nodes
        .keys()
        .map(String::as_str)
        .filter(|id| !quoting.contains(id))
        .collect();
    grow(&mut usable, nodes, |usable, node| {
        !node.discarded
            && !node.replaced
            && node.removal != Some(true)
            && node
                .hub
                .as_ref()
                .is_none_or(|hub| usable.contains(hub.as_str()))
            && node.sources.iter().any(|id| usable.contains(id.as_str()))
    });
    usable
}

/// Releases before this rule wrote `revision_rejected` over `source_removed`.
/// The audit trail still names what each removal hit. A row without a revision
/// number describes the revision that was current when it was written; an older
/// one is judged by its own snapshot. The record only numbers the revision
/// asked about.
fn removal_on_trail(store: &dyn Store, bank: &str, item: &MemoryItem) -> Result<bool, AmError> {
    let unit = projected_unit_id(item.snapshot.as_ref()).unwrap_or(&item.id);
    let Some(record) = store.get_distilled_unit(bank, unit)? else {
        return Ok(false);
    };
    let revision = (1..=record.revision)
        .find(|n| revision_item_id(unit, *n) == item.id)
        .unwrap_or(record.revision);
    for event in store.audit_trail(bank, unit)?.events {
        if event.operation != SOURCE_REMOVED_OPERATION {
            continue;
        }
        let hit = match event.detail.get("revision").and_then(Value::as_u64) {
            Some(hit) => hit == u64::from(revision),
            // The latest revision was still current if a correction has closed
            // it since, and that closing time is the caller's.
            None => removal_written(store, bank, &event.detail)?.is_none_or(|written| {
                item.tx_from <= written
                    && (revision == record.revision
                        || item.tx_until.as_ref().is_none_or(|end| written <= *end))
            }),
        };
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// When a removal row was written, by the store's clock. The row's own time is
/// the stamp the caller gave the discard, so it is read from the `discard` row
/// of the removed item, which the same transaction wrote. A row that names no
/// such item has none.
fn removal_written(store: &dyn Store, bank: &str, row: &Value) -> Result<Option<String>, AmError> {
    let Some(removed) = row.get("removed_id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let events = store.audit_trail(bank, removed)?.events;
    Ok(events
        .into_iter()
        .find(|event| event.operation == "discard" && event.item_id == removed)
        .map(|event| event.timestamp))
}

#[cfg(test)]
#[path = "distilled_withdrawn_tests.rs"]
mod distilled_withdrawn_tests;
