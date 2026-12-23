// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what an erasure leaves in the stored sync
//! copies: nothing of the subject that any key this node holds can open.
//!
//! ## Owns
//! - Every kind of change, in every table that stores copies, sealed and plain,
//!   on both backends
//! - A contested link's journal row, conflict row, and dead letter together
//! - The copies of other owners an erasure keeps
//!
//! ## Does not own
//! - The changes themselves (`copy_owner_fixtures`)
//! - The guard that every table with a payload column is a [`CopyTable`]
//!   (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{journal_content, opened_content};
use crate::apply::ApplyOutcome;
use crate::apply::apply_freshness::test_engine;
use crate::apply_fixtures::{fixture, run_apply};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{CHANGES, STAMP, Subject, store_copy};
use crate::protocol::{ENTITY_KIND_ASSOC, ENTITY_KIND_TRIPLE, SyncContent};
use clio_store::{
    ComplianceStore, CopyTable, DeadLetterStatus, DekProvider, LocalDevKms, PostgresStore,
    ScopedSchema, Store, SyncStore,
};
use std::sync::Arc;

/// Everything this node reads in the bank's copies of one table: the row as it
/// is stored, and the payload each key the node holds opens.
fn readable(
    store: &impl SyncStore,
    kms: &dyn DekProvider,
    table: CopyTable,
    bank: &str,
) -> Vec<String> {
    let key = paired_key();
    match table {
        CopyTable::Journal => store
            .journal_list_since(bank, 0, 50)
            .expect("journal")
            .iter()
            .map(|row| format!("{row:?} {:?}", journal_content(row, &[&key], Some(kms))))
            .collect(),
        CopyTable::DeadLetter => store
            .dead_letter_list(bank, DeadLetterStatus::Open, 50)
            .expect("dead letters")
            .iter()
            .map(|row| {
                let opened = serde_json::from_str(&row.envelope_json)
                    .ok()
                    .and_then(|m| opened_content(&m, &[&key]));
                format!("{row:?} {opened:?}")
            })
            .collect(),
    }
}

fn an_erasure_leaves_no_readable_copy(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let mut left = Vec::new();
    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        for change in CHANGES {
            for sealed in [true, false] {
                let case = format!("{change}, {table:?}, sealed: {sealed}");
                let subject = Subject::seed(store);
                store_copy(store, kms, table, subject.change(change), sealed);
                let before = readable(store, kms, table, &subject.bank);
                assert_eq!(before.len(), 1, "{case}");
                assert!(before[0].contains(&subject.marker), "{case}: {before:?}");

                subject.erase(store);

                let after = readable(store, kms, table, &subject.bank);
                assert_eq!(after.len(), 1, "{case}: the row itself stays");
                if after[0].contains(&subject.marker) || after[0].contains(&subject.id) {
                    left.push(case);
                }
            }
        }
    }
    assert!(
        left.is_empty(),
        "copies an erasure left readable: {left:#?}"
    );
}

#[test]
fn an_erasure_leaves_no_readable_copy_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_readable_copy(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_readable_copy_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_readable_copy(store, kms));
}

/// Run `check` in a private schema: the shared one holds beliefs of other
/// tests, and a triple is not looked up in a database whose beliefs this key
/// store did not seal.
fn on_postgres(check: impl FnOnce(&PostgresStore, &dyn DekProvider)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    check(&store, kms.as_ref());
}

/// A plain link's id holds its relationship. One link that was applied,
/// contested, and refused leaves that id in the journal, the conflict list, and
/// the dead letters, and one erasure clears all three.
fn an_erasure_leaves_no_relationship_of_a_contested_link(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = Subject::seed(store);
    let link = subject.change(ENTITY_KIND_ASSOC);
    store_copy(store, kms, CopyTable::Journal, link.clone(), false);
    let mut older = link.clone();
    older.sync_mutation_id = subject.name("older change");
    older.transaction_time = "2025-12-31T00:00:00Z".into();
    let mut content = older.content_value().clone();
    content["last_updated_at"] = serde_json::json!(older.transaction_time);
    older.content_hash = crate::apply_fixtures::hash_of(&content);
    older.content = SyncContent::Plain(content);
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    assert_eq!(
        run_apply(&engine, &older).expect("apply"),
        ApplyOutcome::ConflictLoser
    );
    let mut refused = link;
    refused.sync_mutation_id = subject.name("refused change");
    store_copy(store, kms, CopyTable::DeadLetter, refused, false);
    let copies = || {
        let conflicts = store.conflict_list(&subject.bank, 50).expect("conflicts");
        [
            readable(store, kms, CopyTable::Journal, &subject.bank).join("\n"),
            readable(store, kms, CopyTable::DeadLetter, &subject.bank).join("\n"),
            format!("{conflicts:?}"),
        ]
    };
    for copy in copies() {
        assert!(copy.contains(&subject.marker), "{copy}");
    }

    subject.erase(store);

    for copy in copies() {
        assert!(!copy.contains(&subject.marker), "{copy}");
    }
}

#[test]
fn an_erasure_leaves_no_relationship_of_a_contested_link_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_relationship_of_a_contested_link(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_relationship_of_a_contested_link_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_relationship_of_a_contested_link(store, kms));
}

/// The copies of another subject stay readable in the same tables, and so does a
/// triple close whose sender said the triple is no one's.
#[test]
fn an_erasure_keeps_the_copies_of_other_owners() {
    let (store, kms) = fixture();
    let erased = Subject::seed(store.as_ref());
    let mut kept = Subject::seed(store.as_ref());
    // Both subjects have records in the bank the erasure runs in.
    let bank = std::mem::replace(&mut kept.bank, erased.bank.clone());
    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        for owner in [serde_json::json!(kept.id), serde_json::Value::Null] {
            let mut close = kept.change(ENTITY_KIND_TRIPLE);
            close.sync_mutation_id = format!("{bank} {table:?} {owner}");
            let mut content = close.content_value().clone();
            content["object"] = serde_json::json!(erased.marker);
            content["note"] = serde_json::json!(kept.marker);
            content["subject_id"] = owner;
            close.content_hash = crate::apply_fixtures::hash_of(&content);
            close.content = crate::protocol::SyncContent::Plain(content);
            store_copy(store.as_ref(), kms.as_ref(), table, close, true);
        }
    }

    erased.erase(store.as_ref());

    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        let copies = readable(store.as_ref(), kms.as_ref(), table, &erased.bank);
        assert_eq!(copies.len(), 2, "{table:?}");
        for copy in copies {
            assert!(copy.contains(&kept.marker), "{table:?}: {copy}");
        }
    }
}
