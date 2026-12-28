// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests a change that reaches a stored item whose content an
//! erasure took: the row stays without content, the change is reported as the
//! loser of a conflict, no journal row or dead letter holds it, and the next
//! change still applies.
//!
//! ## Owns
//! - An item, a task, a failure and an edge change that reach such an item, on
//!   both backends
//!
//! ## Does not own
//! - A purge between the check and the write, and records and payloads that name
//!   another item (`apply_items_purged_tests.rs`)
//! - Last-writer-wins between live items (`apply_items_tests.rs`)
//! - The refusal of an edge of an erased subject (`apply_edges_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a peer change writes over an erasure.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::apply_freshness::test_engine;
use crate::apply::{ApplyEngine, ApplyOutcome, quarantine_stale};
use crate::apply_fixtures::{edge, env, fixture, hash_of, item, item_value, run_apply};
use crate::copy_owner::copy_owner_erase_tests::on_postgres;
use crate::copy_owner_fixtures::{STAMP, Subject};
use crate::credential_fixtures::unique_name;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK, OP_DISCARD,
    OP_INVALIDATE, OP_PRUNE, OP_UPSERT, SyncContent, SyncMutation,
};
use clio_store::{
    AssocEdgeRecord, AssocKind, ComplianceStore, DeadLetterStatus, DekProvider,
    ERASED_SYNC_PAYLOAD, HUB_DISTILL_EDGE_RELATIONSHIP, Store, SyncStore, is_erased_content,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) const LATER: &str = "2026-01-02T00:00:00Z";

/// Each kind of change that carries an item, with the name of that item.
pub(super) const KINDS: [(&str, &str); 3] = [
    (ENTITY_KIND_ITEM, "item"),
    (ENTITY_KIND_TASK, "task-carrier"),
    (ENTITY_KIND_FAILURE, "failure-carrier"),
];

/// `change` under another mutation id and a later stamp, with `edit` on its content.
pub(super) fn again(
    change: &SyncMutation,
    id: &str,
    edit: impl FnOnce(&mut Value),
) -> SyncMutation {
    let mut content = change.content_value().clone();
    edit(&mut content);
    SyncMutation {
        sync_mutation_id: format!("{} {id}", change.sync_mutation_id),
        transaction_time: LATER.into(),
        content_hash: hash_of(&content),
        content: SyncContent::Plain(content),
        ..change.clone()
    }
}

/// A subject whose item, task carrier and failure carrier are derived from an
/// item of another subject, that other subject, and its own item.
pub(super) fn derived(
    store: &(impl Store + SyncStore + ComplianceStore),
    engine: &ApplyEngine<'_>,
) -> (Subject, Subject, String) {
    let subject = Subject::seed(store);
    let source = Subject {
        bank: subject.bank.clone(),
        id: unique_name("source"),
        marker: String::new(),
    };
    let bank = subject.bank.as_str();
    let origin = item(bank, &subject.name("origin"), &source.id, STAMP, "origin");
    store.create_memory_item(&origin, "seed").unwrap();
    for (kind, carrier) in KINDS {
        let applied = run_apply(engine, &subject.change(kind)).unwrap();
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
    (subject, source, origin.id)
}

/// [`derived`] with the other subject erased, which purges the three items.
pub(super) fn purged(
    store: &(impl Store + SyncStore + ComplianceStore),
    engine: &ApplyEngine<'_>,
) -> (Subject, String) {
    let (subject, source, origin) = derived(store, engine);
    source.erase(store);
    (subject, origin)
}

/// Every change that reaches an item without content, by what it does.
fn changes(subject: &Subject, origin: &str) -> Vec<(&'static str, SyncMutation)> {
    let bank = subject.bank.as_str();
    let [item, task, failure] = KINDS.map(|(kind, _)| subject.change(kind));
    let close = |op: &str| SyncMutation {
        op: op.into(),
        ..again(&item, op, |content| {
            *content = json!({"note": subject.marker});
        })
    };
    let link = subject.name("late link");
    let (from, to) = (subject.name("item"), subject.name("target"));
    let mut linked = edge(bank, &link, &from, &to, LATER);
    linked.relationship = Some(subject.marker.clone());
    let linked = serde_json::to_value(linked).unwrap();
    let edge_change = |op: &str| {
        let content = linked.clone();
        env(
            op,
            bank,
            ENTITY_KIND_ASSOC,
            &link,
            op,
            LATER,
            "dev-a",
            content,
        )
    };
    // The stored item belongs to the erased subject, the payload names a live one.
    let renamed = item_value(bank, origin, &subject.id, LATER, &subject.marker);
    vec![
        (
            "a later item",
            again(&item, "later", |c| c["updated_at"] = LATER.into()),
        ),
        (
            "an item that is not valid",
            again(&item, "invalid", |c| c["updated_at"] = "no stamp".into()),
        ),
        ("an item close", close(OP_INVALIDATE)),
        ("an item discard", close(OP_DISCARD)),
        (
            "a later task",
            again(&task, "later", |c| c["task"]["version"] = 2.into()),
        ),
        (
            "the stored task",
            again(&task, "same", |c| c["item"]["updated_at"] = LATER.into()),
        ),
        (
            "a later failure",
            again(&failure, "later", |c| c["failure"]["attempt_n"] = 2.into()),
        ),
        (
            "the stored failure",
            again(&failure, "same", |c| c["item"]["updated_at"] = LATER.into()),
        ),
        ("a new edge", edge_change(OP_UPSERT)),
        ("an edge prune", edge_change(OP_PRUNE)),
        (
            "an item of an erased subject under another subject",
            env(
                "renamed",
                bank,
                ENTITY_KIND_ITEM,
                origin,
                OP_UPSERT,
                LATER,
                "dev-a",
                renamed,
            ),
        ),
    ]
}

fn a_change_keeps_the_purge(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, origin) = purged(store, &engine);
    let bank = subject.bank.as_str();
    let journaled = store.journal_max_seq(bank).unwrap();

    for (what, change) in changes(&subject, &origin) {
        let outcome = run_apply(&engine, &change).unwrap();
        assert_eq!(outcome, ApplyOutcome::ConflictLoser, "{what}");
    }
    assert_eq!(store.journal_max_seq(bank).unwrap(), journaled);
    assert_eq!(
        store
            .dead_letter_count(bank, DeadLetterStatus::Open)
            .unwrap(),
        0
    );
    let link = subject.name("late link");
    assert!(store.get_assoc_edge(bank, &link).unwrap().is_none());

    // Each record names the item that keeps its purge, never text of a change.
    let named: BTreeSet<String> = store
        .conflict_list(bank, 100)
        .unwrap()
        .into_iter()
        .map(|row| row.entity_id)
        .collect();
    let mut kept = BTreeSet::from(KINDS.map(|(_, carrier)| subject.name(carrier)));
    kept.insert(origin);
    assert_eq!(named, kept);
    for id in &kept {
        let read = store.get_memory_item(bank, id).unwrap_err();
        assert!(
            is_erased_content(store, bank, id, &read).unwrap(),
            "{id}: {read}"
        );
    }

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

/// A close of an item of the erased subject itself takes effect, and the
/// journal relays it without its content.
fn a_close_of_an_erased_item_keeps_no_content(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, origin) = purged(store, &engine);
    let bank = subject.bank.as_str();
    for op in [OP_INVALIDATE, OP_DISCARD] {
        let content = json!({"note": subject.marker});
        let change = env(
            op,
            bank,
            ENTITY_KIND_ITEM,
            &origin,
            op,
            LATER,
            "dev-a",
            content,
        );
        assert_eq!(run_apply(&engine, &change).unwrap(), ApplyOutcome::Applied);
        let row = store.journal_get(bank, op).unwrap().unwrap();
        assert_eq!(
            row.content_sealed.as_deref(),
            Some(ERASED_SYNC_PAYLOAD),
            "{op}"
        );
    }
}

/// A change refused before its effect runs, such as a stale one, is quarantined
/// without its content when it names an item without content.
fn a_refused_change_keeps_no_content(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, _) = purged(store, &engine);
    for (kind, _) in KINDS {
        let change = again(&subject.change(kind), "stale", |_| {});
        let envelope = serde_json::to_string(&change).unwrap();
        quarantine_stale(&engine, &subject.bank, &change, &envelope).unwrap();
    }
    let letters = store
        .dead_letter_list(&subject.bank, DeadLetterStatus::Open, 10)
        .unwrap();
    assert_eq!(letters.len(), KINDS.len());
    for letter in letters {
        assert_eq!(letter.envelope_json, ERASED_SYNC_PAYLOAD);
        assert_eq!(letter.detail, "content erased");
    }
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

#[test]
fn sqlite_refused_change_of_a_purged_item_keeps_no_content() {
    let (store, kms) = fixture();
    a_refused_change_keeps_no_content(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_refused_change_of_a_purged_item_keeps_no_content() {
    on_postgres(a_refused_change_keeps_no_content);
}

#[test]
fn sqlite_close_of_an_erased_item_keeps_no_content() {
    let (store, kms) = fixture();
    a_close_of_an_erased_item_keeps_no_content(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_close_of_an_erased_item_keeps_no_content() {
    on_postgres(a_close_of_an_erased_item_keeps_no_content);
}
