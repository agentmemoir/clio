// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for replacing a tree in memory with the stored one.
//!
//! Stored links can disagree: an erasure deletes a leaf without rewriting its
//! parent, and an earlier release wrote the nodes of every process under the same
//! ids. Reading the rows makes one tree of what they hold.
//!
//! ## Owns
//! - The links that hold, the one root and the fan-out bound of a tree read from
//!   its rows
//! - Placing again the leaves only the tree in memory holds
//! - Which nodes then differ from their stored row
//!
//! ## Does not own
//! - Reading and writing rows, and the erasure check (`memtree_hook`)
//!
//! ## Boundary
//!
//! Changes to how a stored tree is read should normally require changes here.
//! Changes to how a leaf is placed should not require changes here.
//!
//! Keep this module focused on rebuilding a tree from its rows.

use crate::memtree::{BankMemTree, MemTreeNode};
use clio_types::AmError;
use std::collections::{HashMap, HashSet};

impl BankMemTree {
    /// Replace this tree with the one `stored` holds, and place again the leaves
    /// only this tree holds. Returns the ids of the nodes that differ from their
    /// stored row, leaving out a leaf not yet checked against the erasures.
    ///
    /// # Errors
    /// A leaf that cannot be placed.
    pub(crate) fn restore(&mut self, stored: Vec<MemTreeNode>) -> Result<HashSet<String>, AmError> {
        let rows: HashMap<String, MemTreeNode> =
            stored.into_iter().map(|n| (n.id.clone(), n)).collect();
        let mut next = BankMemTree::new(&self.bank_id, self.fanout);
        next.nodes.clone_from(&rows);
        next.placement = rows
            .values()
            .filter_map(|n| Some((n.item_id.clone()?, n.id.clone())))
            .collect();
        next.unite();
        let mut unstored: Vec<&MemTreeNode> = self
            .placement
            .values()
            .filter(|id| !rows.contains_key(*id))
            .filter_map(|id| self.nodes.get(id))
            .collect();
        unstored.sort_by_key(|n| (&n.interval_start, &n.id));
        for leaf in unstored {
            let placed = |item: &String| next.placement.contains_key(item);
            if !leaf.item_id.as_ref().is_some_and(placed) {
                next.place(MemTreeNode {
                    parent_id: None,
                    ..leaf.clone()
                })?;
            }
        }
        let unchecked = |item: &String| self.unchecked.contains(item);
        let changed = next
            .nodes
            .values()
            .filter(|n| rows.get(&n.id) != Some(*n))
            .filter(|n| !n.item_id.as_ref().is_some_and(unchecked))
            .map(|n| n.id.clone())
            .collect();
        // Marks only this tree holds stay, and a refresh that started before this
        // read does not apply to the node read now.
        for node in next.nodes.values_mut() {
            if node.depth > 0
                && let Some(mine) = self.nodes.get(&node.id)
            {
                node.dirty |= mine.dirty;
                node.generation = node.generation.max(mine.generation).saturating_add(1);
            }
        }
        next.unchecked = std::mem::take(&mut self.unchecked);
        next.seen_erasures = self.seen_erasures;
        next.backfilled = std::mem::take(&mut self.backfilled);
        next.split.clear();
        next.reparented.clear();
        *self = next;
        Ok(changed)
    }

    /// Make one tree of the nodes: keep the links that hold, give every node the
    /// children that name it, join the rest under one root and split what is too
    /// wide.
    fn unite(&mut self) {
        let (parents, lists) = self.links_that_hold();
        for (id, parent) in parents {
            if let Some(n) = self.nodes.get_mut(&id) {
                n.parent_id = parent;
            }
        }
        let mut changed = Vec::new();
        for (id, children) in lists {
            if let Some(n) = self.nodes.get_mut(&id)
                && n.child_ids != children
            {
                n.child_ids = children;
                changed.push(id);
            }
        }
        changed.extend(self.join_loose());
        self.root_id = self
            .nodes
            .values()
            .find(|n| n.parent_id.is_none())
            .map(|n| n.id.clone());
        while let Some(id) = self
            .nodes
            .values()
            .find(|n| n.depth > 0 && n.child_ids.len() > self.fanout)
            .map(|n| n.id.clone())
        {
            self.split_upwards(&id);
        }
        changed.sort_by_key(|id| self.nodes[id].depth);
        for id in changed {
            self.refresh_interval_from_children(&id);
            if let Some(n) = self.nodes.get_mut(&id) {
                n.dirty = true;
                n.summary_gist = None;
                n.generation = n.generation.saturating_add(1);
            }
            self.mark_ancestors_dirty(&id);
        }
    }

    /// The parent of every node, when the link holds, and the children of every
    /// internal node: those it lists that name it, then the others that do.
    #[allow(clippy::type_complexity)]
    fn links_that_hold(&self) -> (Vec<(String, Option<String>)>, Vec<(String, Vec<String>)>) {
        let mut named: HashMap<&str, Vec<&MemTreeNode>> = HashMap::new();
        let mut parents = Vec::with_capacity(self.nodes.len());
        for node in self.nodes.values() {
            let parent = node.parent_id.as_ref().filter(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|p| p.item_id.is_none() && p.depth == node.depth + 1)
            });
            if let Some(parent) = parent {
                named.entry(parent).or_default().push(node);
            }
            parents.push((node.id.clone(), parent.cloned()));
        }
        let internal = self.nodes.values().filter(|n| n.item_id.is_none());
        let lists = internal.map(|node| {
            let mut others = named.remove(node.id.as_str()).unwrap_or_default();
            others.sort_by_key(|n| (&n.interval_start, &n.id));
            let mut children = Vec::with_capacity(others.len());
            for listed in &node.child_ids {
                if let Some(at) = others.iter().position(|n| n.id == *listed) {
                    children.push(others.remove(at).id.clone());
                }
            }
            children.extend(others.into_iter().map(|n| n.id.clone()));
            (node.id.clone(), children)
        });
        let lists = lists.collect();
        (parents, lists)
    }

    /// Give the nodes without a parent a common one, level by level, until one
    /// internal node is left. Returns the nodes made.
    fn join_loose(&mut self) -> Vec<String> {
        let mut made = Vec::new();
        let mut depth = 0;
        loop {
            let mut loose: Vec<&MemTreeNode> = self
                .nodes
                .values()
                .filter(|n| n.parent_id.is_none())
                .collect();
            if loose.len() <= 1 && loose.iter().all(|n| n.depth > 0) {
                return made;
            }
            loose.retain(|n| n.depth == depth);
            loose.sort_by_key(|n| (&n.interval_start, &n.id));
            let children: Vec<String> = loose.iter().map(|n| n.id.clone()).collect();
            depth += 1;
            if children.is_empty() {
                continue;
            }
            let parent_id = self.next_id("int");
            for id in &children {
                if let Some(n) = self.nodes.get_mut(id) {
                    n.parent_id = Some(parent_id.clone());
                }
            }
            let parent = MemTreeNode {
                id: parent_id.clone(),
                bank_id: self.bank_id.clone(),
                parent_id: None,
                item_id: None,
                depth,
                interval_start: String::new(),
                interval_end: String::new(),
                child_ids: children,
                summary_gist: None,
                dirty: true,
                generation: 1,
                refreshing: false,
                task_id: None,
                last_error: None,
            };
            self.nodes.insert(parent_id.clone(), parent);
            made.push(parent_id);
        }
    }
}

#[cfg(test)]
#[path = "memtree_restore_tests.rs"]
mod memtree_restore_tests;
