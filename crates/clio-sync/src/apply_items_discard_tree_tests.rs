// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a discard applied from a peer
//! keeps a leaf of an item built from the discarded one out of the stored
//! `MemTree`, on SQLite and Postgres.
//!
//! ## Owns
//! - A peer's discard of a source between the search for missing leaves and the
//!   store of a leaf
//!
//! ## Does not own
//! - The other effects of an item discard (`apply_items_tests`)
//! - When a tree looks for missing leaves (`clio-write`)
//!
//! ## Boundary
//!
//! Tests here break when a peer's discard stops reaching the tree count.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::ApplyOutcome;
use crate::apply_fixtures::{env, item};
use crate::bank_marker_fixtures::{Node, on_postgres, on_sqlite};
use crate::copy_owner_fixtures::STAMP;
use crate::credential_fixtures::unique_name;
use crate::protocol::{ENTITY_KIND_ITEM, OP_DISCARD};
use clio_store::{
    AssocEdgeRecord, AssocKind, CorrectionSpec, HUB_DISTILL_EDGE_RELATIONSHIP, MemTreeNodeRecord,
};
use serde_json::json;

fn leaf(bank: &str, item: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: format!("leaf-{item}"),
        bank_id: bank.to_owned(),
        parent_id: None,
        item_id: Some(item.to_owned()),
        depth: 0,
        interval_start: STAMP.to_owned(),
        interval_end: STAMP.to_owned(),
        child_ids: Vec::new(),
        summary_gist: None,
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: STAMP.to_owned(),
        updated_at: STAMP.to_owned(),
    }
}

fn a_peers_discard_of_a_source_refuses_the_older_revision(node: &Node<'_>) {
    let store = node.store;
    let bank = unique_name("b-peer-discard");
    let [source, older, current, kept] =
        ["source", "older", "current", "kept"].map(|n| format!("{bank}-{n}"));
    let fresh = |id: &str| item(&bank, id, &format!("subject-{id}"), STAMP, "text");
    for id in [&source, &older, &kept] {
        store.create_memory_item(&fresh(id), "agent").expect("item");
    }
    let quotes = AssocEdgeRecord {
        id: format!("{bank}-edge"),
        bank_id: bank.clone(),
        source_id: older.clone(),
        target_id: source.clone(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
        weight: 0.5,
        last_updated_at: STAMP.into(),
    };
    store.put_assoc_edge(&quotes).expect("edge");
    let mut revision = store
        .get_memory_item(&bank, &older)
        .expect("read")
        .expect("older");
    revision.id = current.clone();
    let correction = CorrectionSpec {
        bank_id: bank.clone(),
        prior_item_id: older.clone(),
        new_item: revision,
        reason: "wording".into(),
        actor: "agent".into(),
        timestamp: STAMP.into(),
    };
    store.correct_item(&correction).expect("correct");
    let named = || {
        let mut named = store.memtree_unplaced(&bank, "", 100).expect("search");
        named.sort();
        named
    };
    assert_eq!(
        named(),
        [current, kept.clone(), older.clone(), source.clone()]
    );
    let seen = store.memtree_erasures(&bank, &[]).expect("count").count;

    let discard = env(
        &format!("m-{bank}"),
        &bank,
        ENTITY_KIND_ITEM,
        &source,
        OP_DISCARD,
        STAMP,
        "dev-a",
        json!({}),
    );
    assert_eq!(node.apply(&discard), ApplyOutcome::Applied);

    let nodes = [leaf(&bank, &older)];
    let stored = store
        .commit_memtree_rows(&bank, &nodes, seen)
        .expect("commit");
    assert!(!stored, "the older revision quotes the discarded source");
    // The corrected revision copies the older one, so it holds the source's text too.
    assert_eq!(named(), [kept]);
}

#[test]
fn a_peers_discard_of_a_source_refuses_the_older_revision_on_sqlite() {
    on_sqlite(a_peers_discard_of_a_source_refuses_the_older_revision);
}

#[test]
fn a_peers_discard_of_a_source_refuses_the_older_revision_on_postgres() {
    on_postgres(a_peers_discard_of_a_source_refuses_the_older_revision);
}
