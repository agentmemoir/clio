// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the per-subject item counts of one bank on both backends.
//!
//! ## Owns
//! - Counts, byte order, paging, and bank isolation of `subject_item_counts`
//!
//! ## Does not own
//! - The items of one subject (`compliance_store_*_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the counts, their order, or their paging change.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::{memory_item, spec};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::shared_slot_test_support::on_shared_slot;
use crate::sqlite::SqliteStore;
use crate::subject_items::{SubjectItemCount, SubjectItemStore};
use crate::subject_slot::subject_slot_fixtures::SlotStore;
use std::sync::Arc;

fn kms() -> Arc<dyn DekProvider> {
    Arc::new(LocalDevKms::new())
}

/// `b` sorts after `C` in byte order and before it in most locales. `d` uses the
/// key slot its banks share, the others a slot of their bank.
fn run_counts(store: &(impl SlotStore + SubjectItemStore + ComplianceStore)) {
    store.sql(&on_shared_slot(&["bank-a"], "d"));
    for (id, bank, subject) in [
        ("i1", "bank-a", "b"),
        ("i2", "bank-a", "C"),
        ("i3", "bank-a", "b"),
        ("i4", "bank-a", "d"),
        ("i5", "bank-b", "elsewhere"),
        // No subject was given, so each item sits under the id Clio generated,
        // and so does its later revision.
        ("itm-cli-1", "bank-a", "itm-cli-1"),
        ("own-revised", "bank-a", "itm-cli-1"),
        ("itm-mcp-1", "bank-a", "itm-mcp-1"),
        // The caller chose the item id and gave no subject.
        ("note", "bank-a", "note"),
        // An item id that equals a named subject hides none of its items.
        ("alice", "bank-a", "alice"),
        ("i8", "bank-a", "alice"),
        ("i9", "bank-a", "alice"),
        // Neither names a self-owned item of its bank, so both are subjects.
        ("i6", "bank-a", "i2"),
        ("i7", "bank-b", "itm-cli-1"),
    ] {
        store
            .create_memory_item(&memory_item(bank, id, subject), "tester")
            .unwrap();
    }
    let row = |subject: &str, items| SubjectItemCount {
        subject_id: subject.to_owned(),
        items,
    };
    assert_eq!(
        store.subject_item_counts("bank-a", 50, 0).unwrap(),
        (
            vec![
                row("C", 1),
                row("alice", 3),
                row("b", 2),
                row("d", 1),
                row("i2", 1),
                row("note", 1),
            ],
            6
        ),
        "only an id Clio generated for an item without a subject is no subject"
    );
    assert_eq!(
        store.subject_item_counts("bank-b", 50, 0).unwrap(),
        (vec![row("elsewhere", 1), row("itm-cli-1", 1)], 2),
        "an item of another bank hides no subject"
    );
    assert_eq!(
        store.subject_item_counts("bank-a", 1, 2).unwrap(),
        (vec![row("b", 2)], 6),
        "a page keeps the total before paging"
    );
    assert_eq!(
        store
            .subject_item_counts("bank-a", usize::MAX, usize::MAX)
            .unwrap(),
        (vec![], 6)
    );
    assert_eq!(
        store.subject_item_counts("bank-none", 50, 0).unwrap(),
        (vec![], 0)
    );
    for subject in ["b", "d"] {
        let erased = store
            .erase_subject(&spec("bank-a", subject, subject))
            .unwrap();
        assert!(!erased.item_ids.is_empty(), "{subject} had items to erase");
    }
    assert_eq!(
        store.subject_item_counts("bank-a", 50, 0).unwrap(),
        (
            vec![row("C", 1), row("alice", 3), row("i2", 1), row("note", 1)],
            4
        ),
        "an erased subject holds nothing, on either kind of key slot"
    );
}

#[test]
fn sqlite_counts_the_items_of_each_subject() {
    run_counts(&SqliteStore::open_in_memory(kms()).unwrap());
}

#[test]
fn postgres_counts_the_items_of_each_subject() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    run_counts(&PostgresStore::open(schema.url(), kms()).unwrap());
}
