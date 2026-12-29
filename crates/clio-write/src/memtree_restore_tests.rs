// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving what tree the stored nodes give back.
//!
//! ## Owns
//! - Stored links that disagree, and what reading the rows makes of them
//! - The leaves and marks only the tree in memory holds
//!
//! ## Does not own
//! - When the rows are read and written (`memtree_hook_restart_tests`)
//! - How a leaf is placed (`memtree_attach_tests`)
//!
//! ## Boundary
//!
//! A new rule for reading a stored tree should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::memtree::{AttachLeaf, BankMemTree, MemTreeNode};

const BANK: &str = "restore-bank";
const FANOUT: usize = 3;

fn leaf(item_id: &str, at: usize) -> AttachLeaf {
    AttachLeaf {
        item_id: item_id.into(),
        bank_id: BANK.into(),
        interval_start: format!("{at:02}"),
        interval_end: format!("{at:02}"),
        gist: None,
        task_id: None,
    }
}

/// A tree of `fanout` holding `items` oldest first.
fn tree_of(items: &[&str], fanout: usize) -> BankMemTree {
    let mut tree = BankMemTree::new(BANK, fanout);
    for (n, item) in items.iter().enumerate() {
        tree.attach_leaf(leaf(item, n)).expect("attach");
    }
    tree
}

fn rows(tree: &BankMemTree) -> Vec<MemTreeNode> {
    tree.nodes.values().cloned().collect()
}

fn leaf_of(tree: &BankMemTree, item: &str) -> String {
    tree.leaf_node_id_for_item(item).expect("placed").to_owned()
}

/// One root, every node listing exactly the nodes that name it, no more than
/// `FANOUT` of them, and `items` placed.
fn check(tree: &BankMemTree, items: &[&str]) {
    let roots: Vec<_> = tree
        .nodes
        .values()
        .filter(|n| n.parent_id.is_none())
        .map(|n| &n.id)
        .collect();
    assert_eq!(roots, tree.root_id.iter().collect::<Vec<_>>());
    for node in tree.nodes.values() {
        let mut named: Vec<_> = tree
            .nodes
            .values()
            .filter(|n| n.parent_id.as_ref() == Some(&node.id))
            .map(|n| &n.id)
            .collect();
        let mut listed: Vec<_> = node.child_ids.iter().collect();
        named.sort();
        listed.sort();
        assert_eq!(listed, named, "{}", node.id);
        assert!(listed.len() <= FANOUT, "{listed:?}");
        let parent = node.parent_id.as_ref().map(|id| tree.nodes[id].depth);
        assert!(parent.is_none_or(|depth| depth == node.depth + 1));
    }
    let mut placed: Vec<_> = tree.placement.keys().map(String::as_str).collect();
    placed.sort_unstable();
    assert_eq!(placed, items);
}

#[test]
fn a_stored_tree_that_agrees_is_read_as_it_is() {
    let stored = tree_of(&["a", "b", "c", "d"], FANOUT);
    let mut read = BankMemTree::new(BANK, FANOUT);

    let changed = read.restore(rows(&stored)).expect("restore");

    assert!(changed.is_empty(), "{changed:?}");
    assert_eq!(
        (&read.nodes, &read.root_id),
        (&stored.nodes, &stored.root_id)
    );
    check(&read, &["a", "b", "c", "d"]);
}

#[test]
fn a_child_without_a_row_leaves_its_parent() {
    let stored = tree_of(&["a", "b"], FANOUT);
    let gone = leaf_of(&stored, "a");
    let parent = stored.nodes[&gone].parent_id.clone().expect("parent");
    let mut read = BankMemTree::new(BANK, FANOUT);

    let left = rows(&stored).into_iter().filter(|n| n.id != gone).collect();
    let changed = read.restore(left).expect("restore");

    assert!(changed.contains(&parent), "{changed:?}");
    assert!(read.nodes[&parent].dirty && read.nodes[&parent].summary_gist.is_none());
    check(&read, &["b"]);
}

#[test]
fn trees_written_apart_are_joined_under_one_root() {
    // One level and two levels, as writers that never read each other leave them.
    let low = tree_of(&["a", "b"], FANOUT);
    let high = tree_of(&["c", "d", "e", "f"], FANOUT);
    let mut read = BankMemTree::new(BANK, FANOUT);

    let both = rows(&low).into_iter().chain(rows(&high)).collect();
    let changed = read.restore(both).expect("restore");

    assert!(!changed.is_empty());
    check(&read, &["a", "b", "c", "d", "e", "f"]);
}

#[test]
fn a_stored_node_with_too_many_children_is_split() {
    let items = ["a", "b", "c", "d", "e", "f", "g"];
    let stored = tree_of(&items, 8);
    let mut read = BankMemTree::new(BANK, FANOUT);

    read.restore(rows(&stored)).expect("restore");

    check(&read, &items);
}

#[test]
fn a_leaf_not_stored_yet_is_placed_again_and_stored_once_checked() {
    let stored = tree_of(&["a", "b"], FANOUT);
    let mut mine = BankMemTree::new(BANK, FANOUT);
    mine.restore(rows(&stored)).expect("restore");
    mine.attach_leaf(leaf("c", 2)).expect("attach");
    // "c" was checked against the erasures, "d" not yet.
    mine.unchecked.clear();
    mine.attach_leaf(leaf("d", 3)).expect("attach");

    let changed = mine.restore(rows(&stored)).expect("restore");

    check(&mine, &["a", "b", "c", "d"]);
    assert!(changed.contains(&leaf_of(&mine, "c")), "{changed:?}");
    assert!(!changed.contains(&leaf_of(&mine, "d")), "{changed:?}");
}

#[test]
fn a_mark_only_this_tree_holds_stays() {
    let mut stored = tree_of(&["a", "b"], FANOUT);
    let root = stored.root_id.clone().expect("root");
    stored.node_mut(&root).expect("root").dirty = false;
    let mut mine = BankMemTree::new(BANK, FANOUT);
    mine.restore(rows(&stored)).expect("restore");
    mine.node_mut(&root).expect("root").dirty = true;
    let generation = mine.nodes[&root].generation;

    let changed = mine.restore(rows(&stored)).expect("restore");

    assert!(changed.is_empty(), "{changed:?}");
    assert!(mine.nodes[&root].dirty);
    // A refresh that started before the read does not apply to what was read.
    assert!(mine.nodes[&root].generation > generation);
}
