// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests a change that reaches a stored item whose content an
//! erasure took: the row stays without content, the change is reported as the
//! loser of a conflict, and the next change still applies.
//!
//! ## Owns
//! - An item, a task, a failure and an edge change that reach such an item, on
//!   both backends
//!
//! ## Does not own
//! - Last-writer-wins between live items (`apply_items_tests.rs`)
//! - The refusal of an edge of an erased subject (`apply_edges_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a peer change writes over an erasure.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::ApplyOutcome;
use crate::apply::apply_freshness::test_engine;
use crate::apply_fixtures::{edge, env, fixture, hash_of, item, item_value, run_apply};
use crate::copy_owner::copy_owner_erase_tests::on_postgres;
use crate::copy_owner_fixtures::{STAMP, Subject};
use crate::credential_fixtures::unique_name;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK, OP_UPSERT,
    SyncContent, SyncMutation,
};
use clio_store::{
    AssocEdgeRecord, AssocKind, ComplianceStore, DekProvider, HUB_DISTILL_EDGE_RELATIONSHIP, Store,
    SyncStore, is_erased_content,
};

const LATER: &str = "2026-01-02T00:00:00Z";

/// The next version of the record of `change`, made later.
fn later(change: &SyncMutation) -> SyncMutation {
    let mut content = change.content_value().clone();
    match change.entity_kind.as_str() {
        ENTITY_KIND_TASK => content["task"]["version"] = 2.into(),
        ENTITY_KIND_FAILURE => content["failure"]["attempt_n"] = 2.into(),
        _ => content["updated_at"] = LATER.into(),
    }
    SyncMutation {
        sync_mutation_id: format!("{} later", change.sync_mutation_id),
        transaction_time: LATER.into(),
        content_hash: hash_of(&content),
        content: SyncContent::Plain(content),
        ..change.clone()
    }
}

/// The subject's item and the carriers of its task and its failure are derived
/// from an item of another subject. The erasure of that subject purges them.
fn a_change_keeps_the_purge(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = Subject::seed(store);
    let source = Subject {
        bank: subject.bank.clone(),
        id: unique_name("source"),
        marker: String::new(),
    };
    let bank = subject.bank.as_str();
    let origin = item(bank, &subject.name("origin"), &source.id, STAMP, "origin");
    store.create_memory_item(&origin, "seed").unwrap();
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let kinds = [
        (ENTITY_KIND_ITEM, "item"),
        (ENTITY_KIND_TASK, "task-carrier"),
        (ENTITY_KIND_FAILURE, "failure-carrier"),
    ];
    for (kind, carrier) in kinds {
        let applied = run_apply(&engine, &subject.change(kind)).unwrap();
        assert_eq!(applied, ApplyOutcome::Applied, "{kind}");
        let id = subject.name(&format!("derived {carrier}"));
        store
            .put_assoc_edge(&AssocEdgeRecord {
                assoc_kind: AssocKind::Explicit,
                relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
                ..edge(bank, &id, &subject.name(carrier), &origin.id, STAMP)
            })
            .unwrap();
    }
    source.erase(store);

    for (kind, carrier) in kinds {
        let outcome = run_apply(&engine, &later(&subject.change(kind))).unwrap();
        assert_eq!(outcome, ApplyOutcome::ConflictLoser, "{kind}");
        let id = subject.name(carrier);
        let read = store.get_memory_item(bank, &id).unwrap_err();
        assert!(
            is_erased_content(store, bank, &id, &read).unwrap(),
            "{kind}: {read}"
        );
    }
    let link = subject.name("late link");
    let (from, to) = (subject.name("item"), subject.name("target"));
    let linked = serde_json::to_value(edge(bank, &link, &from, &to, LATER)).unwrap();
    let change = env(
        "late link",
        bank,
        ENTITY_KIND_ASSOC,
        &link,
        OP_UPSERT,
        LATER,
        "dev-a",
        linked,
    );
    assert_eq!(
        run_apply(&engine, &change).unwrap(),
        ApplyOutcome::ConflictLoser
    );
    assert!(store.get_assoc_edge(bank, &link).unwrap().is_none());

    // Each record names the item that keeps its purge, never text of a change.
    let mut named: Vec<String> = store
        .conflict_list(bank, 10)
        .unwrap()
        .into_iter()
        .map(|row| row.entity_id)
        .collect();
    named.sort();
    let mut kept = vec![subject.name("item"), subject.name("item")];
    kept.extend([
        subject.name("task-carrier"),
        subject.name("failure-carrier"),
    ]);
    kept.sort();
    assert_eq!(named, kept);

    let next = subject.name("next");
    let content = item_value(bank, &next, &subject.id, LATER, "next");
    let change = env(
        "next",
        bank,
        ENTITY_KIND_ITEM,
        &next,
        OP_UPSERT,
        LATER,
        "dev-a",
        content,
    );
    assert_eq!(run_apply(&engine, &change).unwrap(), ApplyOutcome::Applied);
}

#[test]
fn sqlite_change_keeps_the_purge_of_a_stored_item() {
    let (store, kms) = fixture();
    a_change_keeps_the_purge(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_change_keeps_the_purge_of_a_stored_item() {
    on_postgres(a_change_keeps_the_purge);
}
