// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what an open and a repeat of an erasure leave
//! in a store whose first erasure ran on a release that has no key of a bank and
//! records no owner of a sync copy.
//!
//! ## Owns
//! - The state that erasure left: the key slot of each journal row, the kept
//!   beliefs, and the deleted links and triples
//! - The copies that hold content after the open and after the repeat, on both
//!   backends
//!
//! ## Does not own
//! - The changes (`copy_owner_fixtures`)
//! - An erasure that runs on this version alone (`copy_owner_erase_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_erase_tests::readable;
use super::{journal_content, record_owners_before_erasure};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{CHANGES, Subject, store_copy};
use crate::credential_fixtures::unique_name;
use clio_store::shared_slot_test_support::{RELEASED_SCHEMA, on_shared_slot};
use clio_store::{
    BeliefStore, ComplianceStore, CopyTable, DekProvider, LocalDevKms, PostgresStore, ScopedSchema,
    SqliteStore, Store, SyncStore, composite_row_id,
};
use std::fmt::Write as _;
use std::sync::Arc;

/// What still has text of its subject once this version has opened the store. The
/// open runs no erasure of its own; a repeat of the erasure empties all of it.
const AFTER_OPEN: [&str; 9] = [
    "Journal item, sent sealed",
    "Journal belief, sent sealed",
    "Journal task, sent sealed",
    "Journal failure, sent sealed",
    "Journal assoc_edge, sent sealed",
    "Journal assoc_edge, sent plain",
    "Journal triple, sent sealed",
    "Journal triple of an earlier sender, sent sealed",
    "Journal triple of an earlier sender, sent plain",
];

/// Seal the journal rows of `subject` the way the release did: under the subject
/// a payload names at its top level, else under one fixed slot.
fn reseal(store: &impl SyncStore, kms: &dyn DekProvider, subject: &Subject) -> String {
    let mut sql = String::new();
    for row in store
        .journal_list_since(&subject.bank, 0, 50)
        .expect("journal")
    {
        if row.client_encrypted {
            continue;
        }
        let content = journal_content(&row, &[], Some(kms))
            .expect("key store")
            .expect("this node sealed it");
        let slot = content["subject_id"].as_str().unwrap_or("sync-journal");
        let id = &row.sync_mutation_id;
        let sealed = kms
            .encrypt(
                "journal.content",
                &composite_row_id(&[&subject.bank, id]),
                slot,
                &serde_json::to_vec(&content).expect("payload"),
            )
            .expect("seal")
            .to_storage_string();
        writeln!(
            sql,
            "UPDATE sync_mutations SET content_sealed = '{sealed}' WHERE sync_mutation_id = '{id}';"
        )
        .expect("a string takes the text");
    }
    sql
}

/// What the release did to the rows of an erased subject: the links and triples
/// go, the persona copies are blanked, and the items, the beliefs, and every other
/// sync copy stay. The key is destroyed next.
fn erase_as_released(subject: &Subject) -> String {
    let Subject { bank, id, .. } = subject;
    format!(
        r#"DELETE FROM assoc_edges WHERE bank_id = '{bank}';
           DELETE FROM triples WHERE bank_id = '{bank}';
           UPDATE sync_mutations SET content_sealed = NULL, encrypted = 0
             WHERE bank_id = '{bank}' AND entity_kind = 'persona';
           UPDATE sync_dead_letter SET envelope_json = '{{"erased":true}}'
             WHERE bank_id = '{bank}' AND envelope_json LIKE '%"entity_kind":"persona"%';
           UPDATE subject_keys SET dek_ref = 'shredded', status = 'shredded', shredded_at = 't1'
             WHERE subject_id = '{id}';
           INSERT INTO compliance_tombstones (id, bank_id, request_id, legal_basis,
             subject_hash, reason_code, deleted_at)
             VALUES ('ct-{bank}', '{bank}', 'first', 'GDPR_ART_17', 'hash', 'SHRED', 't1');"#
    )
}

/// The cases with a payload that still gives this node text of its subject.
fn holding(
    store: &impl SyncStore,
    kms: &dyn DekProvider,
    cases: &[(String, CopyTable, Subject)],
) -> Vec<String> {
    let mut held = Vec::new();
    for (case, table, Subject { bank, marker, .. }) in cases {
        let copies = match table {
            CopyTable::Journal => store
                .journal_list_since(bank, 0, 50)
                .expect("journal")
                .iter()
                .filter_map(|row| {
                    journal_content(row, &[&paired_key()], Some(kms)).expect("key store")
                })
                .map(|payload| payload.to_string())
                .collect(),
            CopyTable::DeadLetter => readable(store, kms, *table, bank),
        };
        if copies.iter().any(|copy| copy.contains(marker)) {
            held.push(case.clone());
        }
    }
    held
}

fn a_repeat_erasure_leaves_no_content<S>(
    kms: &dyn DekProvider,
    open: &dyn Fn() -> S,
    execute: &dyn Fn(&S, &str),
) where
    S: Store + SyncStore + ComplianceStore + BeliefStore,
{
    let store = open();
    let mut cases = Vec::new();
    let mut released = String::from(RELEASED_SCHEMA);
    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        for change in CHANGES {
            for sealed in [true, false] {
                let (bank, id) = (unique_name("bank"), unique_name("subject"));
                execute(&store, &on_shared_slot(&[&bank], &id));
                let subject = Subject::seed_as(&store, bank, id);
                store_copy(&store, kms, table, subject.change(change), sealed);
                released += &reseal(&store, kms, &subject);
                released += &erase_as_released(&subject);
                let form = if sealed { "sealed" } else { "plain" };
                cases.push((format!("{table:?} {change}, sent {form}"), table, subject));
            }
        }
    }
    // The second half of the cases is the dead letters. Without this content,
    // they would show nothing after the open whatever the open did.
    let dead_letters = holding(&store, kms, &cases[cases.len() / 2..]);
    assert_eq!(dead_letters.len(), 2 * CHANGES.len(), "{dead_letters:?}");
    execute(&store, &released);
    drop(store);
    for (.., subject) in &cases {
        kms.destroy_dek(&subject.id).expect("destroy");
    }

    let store = open();
    assert_eq!(holding(&store, kms, &cases), AFTER_OPEN);
    // The kept belief rows were sealed under the destroyed key.
    let beliefs = |subject: &Subject| store.list_beliefs(&subject.bank);
    let kept = cases.iter().filter(|(.., s)| beliefs(s).is_err()).count();
    assert_eq!(kept, 2, "one for each form of the applied belief");
    for (.., subject) in &cases {
        record_owners_before_erasure(&store, kms, &subject.id, || Ok(vec![paired_key()]))
            .expect("owners");
        subject.erase(&store);
    }
    assert_eq!(holding(&store, kms, &cases), [""; 0]);
    for (case, _, subject) in &cases {
        assert_eq!(beliefs(subject).expect("beliefs"), [], "{case}");
    }
}

#[test]
fn a_repeat_of_a_released_erasure_leaves_no_content_on_sqlite() {
    let dir = std::env::temp_dir().join(unique_name("clio-released-erasure"));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let open = || SqliteStore::open(&dir.join("clio.db"), Arc::clone(&kms)).expect("sqlite");
    a_repeat_erasure_leaves_no_content(kms.as_ref(), &open, &|store, sql| {
        store.test_execute(sql).expect("sql");
    });
    std::fs::remove_dir_all(dir).expect("remove the scratch directory");
}

#[test]
fn a_repeat_of_a_released_erasure_leaves_no_content_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let open = || PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    a_repeat_erasure_leaves_no_content(kms.as_ref(), &open, &|store, sql| {
        store.test_execute(sql).expect("sql");
    });
}
