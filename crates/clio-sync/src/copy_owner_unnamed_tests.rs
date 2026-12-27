// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a recorded erasure does with a refused change
//! of a record that belongs to a subject and does not say to which one.
//!
//! ## Owns
//! - Such a change keeps no content: stored before the erasure, left behind and late,
//!   sealed and plain, on both backends
//! - The kinds of change that belong to no subject
//!
//! ## Does not own
//! - A triple close that names no subject (`copy_owner_close_tests`)
//!
//! ## Boundary
//!
//! A new kind of change should pass here without an edit.
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner;
use super::copy_owner_erase_tests::{on_postgres, readable};
use super::copy_owner_tests::earlier_letter;
use super::record_copy_owners;
use crate::apply_fixtures::{env, fixture};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{STAMP, Subject, store_copy, wire};
use crate::protocol::{
    ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK, OP_UPSERT,
    SyncContent, SyncMutation,
};
use clio_store::{ComplianceStore, CopyTable, DekProvider, OWNERLESS_KINDS, Store, SyncStore};
use serde_json::json;

/// A change of `kind` with text of `subject` that does not name it.
fn unnamed(subject: &Subject, kind: &str) -> SyncMutation {
    let mut change = subject.change(kind);
    change.content = SyncContent::Plain(json!({"text": subject.marker}));
    change
}

/// The kinds of change whose content names a subject.
const KINDS: [&str; 4] = [
    ENTITY_KIND_ITEM,
    ENTITY_KIND_BELIEF,
    ENTITY_KIND_TASK,
    ENTITY_KIND_FAILURE,
];

/// A refused change that was stored before the store recorded any erasure.
fn the_first_erasure_empties_a_refused_change_that_names_no_subject(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = Subject::seed(store);
    for kind in KINDS {
        for sealed in [true, false] {
            let mut change = unnamed(&subject, kind);
            change.sync_mutation_id = subject.name(&format!("{kind}, sealed: {sealed}"));
            store_copy(store, kms, CopyTable::DeadLetter, change, sealed);
        }
    }
    let left = || {
        let mut copies = readable(store, kms, CopyTable::DeadLetter, &subject.bank);
        assert_eq!(copies.len(), 2 * KINDS.len(), "the rows themselves stay");
        copies.retain(|copy| copy.contains(&subject.marker));
        copies
    };
    assert!(!store.records_erasure().expect("read"), "no erasure yet");
    assert_eq!(left().len(), 2 * KINDS.len());

    subject.erase(store);

    let left = left();
    assert!(left.is_empty(), "changes left readable: {left:#?}");
}

#[test]
fn the_first_erasure_empties_a_refused_change_that_names_no_subject_on_sqlite() {
    let (store, kms) = fixture();
    the_first_erasure_empties_a_refused_change_that_names_no_subject(store.as_ref(), kms.as_ref());
}

#[test]
fn the_first_erasure_empties_a_refused_change_that_names_no_subject_on_postgres() {
    on_postgres(|store, kms| {
        the_first_erasure_empties_a_refused_change_that_names_no_subject(store, kms);
    });
}

fn an_erasure_leaves_no_refused_change_that_names_no_subject(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let letters = |subject: &Subject| {
        let copies = readable(store, kms, CopyTable::DeadLetter, &subject.bank);
        assert_eq!(copies.len(), 1, "the row itself stays");
        copies[0].contains(&subject.marker)
    };
    for kind in KINDS {
        let early = Subject::seed(store);
        store_copy(
            store,
            kms,
            CopyTable::DeadLetter,
            unnamed(&early, kind),
            true,
        );
        assert!(letters(&early), "{kind}: no erasure yet");
    }
    let mut left = Vec::new();
    for (kind, sealed) in KINDS
        .into_iter()
        .flat_map(|kind| [(kind, true), (kind, false)])
    {
        let late = Subject::seed(store);
        late.erase(store);
        store_copy(
            store,
            kms,
            CopyTable::DeadLetter,
            unnamed(&late, kind),
            sealed,
        );
        if letters(&late) {
            left.push(format!("late {kind}, sealed: {sealed}"));
        }
        // Stored after the erasure, as a copy its build did not reach is.
        let behind = Subject::seed(store);
        behind.erase(store);
        let change = wire(&unnamed(&behind, kind), sealed);
        let envelope = serde_json::to_string(&change).expect("envelope");
        let letter = earlier_letter(&behind.bank, &change.sync_mutation_id, envelope);
        store.dead_letter_open(&letter).expect("dead letter");
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        if letters(&behind) {
            left.push(format!("left behind {kind}, sealed: {sealed}"));
        }
    }
    assert!(left.is_empty(), "changes left readable: {left:#?}");
}

#[test]
fn an_erasure_leaves_no_refused_change_that_names_no_subject_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_refused_change_that_names_no_subject(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_refused_change_that_names_no_subject_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_refused_change_that_names_no_subject(store, kms));
}

/// The store's list of kinds without a subject is every kind of the protocol whose
/// change gives no owner.
#[test]
fn the_kinds_without_a_subject_are_the_ones_that_give_no_owner() {
    let (store, _kms) = fixture();
    let ownerless: Vec<&str> = include_str!("protocol.rs")
        .lines()
        .filter_map(|line| {
            line.strip_prefix("pub const ENTITY_KIND_")?
                .split('"')
                .nth(1)
        })
        .filter(|kind| {
            let content = json!({"subject_id": "someone"});
            let change = env(
                "m", "bank", kind, "entity", OP_UPSERT, STAMP, "dev-a", content,
            );
            copy_owner(store.as_ref(), "bank", &change)
                .expect("owner")
                .is_none()
        })
        .collect();
    let mut listed = OWNERLESS_KINDS;
    listed.sort_unstable();
    let mut found = ownerless;
    found.sort_unstable();
    assert_eq!(found, listed);
}
