// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres tests of the bank-key rekey:
//! the persona records and summary gists an earlier build sealed under the
//! bank id's key slot move to the bank's own slot at open, a second open
//! changes nothing, and erasing a subject whose id equals a bank id leaves
//! that bank's content readable and writable.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::COLUMNS;
use super::bank_key_rekey_tests::{GIST, node, preference};
use crate::compliance_store::ComplianceStore;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::{memory_item, persona_with_context, spec};
use crate::migrate::IntoAmError;
use crate::persona_store::PersonaStore;
use crate::postgres::PostgresStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::bank_key_slot;
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

/// Every bank-sealed value of one bank as `(column, row id parts, stored)`.
fn sealed_values(store: &PostgresStore, bank: &str) -> Vec<(&'static str, Vec<String>, String)> {
    let mut out = Vec::new();
    for column in &COLUMNS {
        let parts = if column.parts.is_empty() {
            String::new()
        } else {
            format!(", {}", column.parts)
        };
        let sql = format!(
            "SELECT {col}, id, bank_id{parts} FROM {table} \
             WHERE {col} IS NOT NULL AND bank_id = $1 ORDER BY id",
            col = column.name,
            table = column.table,
        );
        let rows = store
            .with_client(|c| c.query(&sql, &[&bank]).am("read sealed values"))
            .unwrap();
        for row in rows {
            let values: Vec<String> = (1..row.len()).map(|i| row.get(i)).collect();
            out.push((column.name, values, row.get(0)));
        }
    }
    out
}

fn slots(store: &PostgresStore, bank: &str) -> Vec<String> {
    sealed_values(store, bank)
        .iter()
        .map(|(_, _, stored)| {
            CiphertextEnvelope::from_storage_string(stored)
                .unwrap()
                .subject_id
        })
        .collect()
}

/// Seal every bank value of one bank again the way an earlier build did:
/// under the slot the bank id names, bound to the same field and row.
fn seal_as_earlier_build(store: &PostgresStore, kms: &dyn DekProvider, bank: &str) {
    for (i, (_, values, stored)) in sealed_values(store, bank).into_iter().enumerate() {
        // `sealed_values` lists the columns in `COLUMNS` order, one row each.
        let column = &COLUMNS[i];
        let row_id = (column.row_id)(&values);
        let envelope = CiphertextEnvelope::from_storage_string(&stored).unwrap();
        let plain = kms.decrypt(column.field, &row_id, &envelope).unwrap();
        let legacy = kms
            .encrypt(column.field, &row_id, bank, &plain)
            .unwrap()
            .to_storage_string();
        let sql = format!(
            "UPDATE {} SET {} = $1 WHERE id = $2",
            column.table, column.name
        );
        store
            .with_client(|c| {
                c.execute(&sql, &[&legacy, &values[0]])
                    .am("seal as an earlier build")
            })
            .unwrap();
    }
}

fn write_bank(store: &PostgresStore, bank: &str) {
    store
        .put_stable_entry(&persona_with_context(bank), "agent")
        .unwrap();
    store
        .put_preference_state(&preference(bank), "agent")
        .unwrap();
    store
        .upsert_memtree_node(&node(bank, &unique("pg-node-rekey")))
        .unwrap();
}

fn assert_readable(store: &PostgresStore, bank: &str) {
    let doc = store.get_persona_document(bank).unwrap();
    assert_eq!(doc.stable[0].value, "stable value");
    assert_eq!(
        doc.stable[0].context.as_deref(),
        Some("another subject's persona context")
    );
    let pref = store
        .get_preference(bank, "brevity_affinity")
        .unwrap()
        .unwrap();
    assert_eq!(pref.context.as_deref(), Some("preference context"));
    let nodes = store
        .query_memtree_nodes(&crate::memtree_model::MemTreeQuery {
            bank_id: bank.into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nodes[0].summary_gist.as_deref(), Some(GIST));
}

#[test]
fn postgres_content_an_earlier_build_sealed_under_the_bank_id_moves_at_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-rekey");
    {
        let store = open(&dyn_kms);
        write_bank(&store, &bank);
        seal_as_earlier_build(&store, kms.as_ref(), &bank);
        let legacy = slots(&store, &bank);
        assert_eq!(legacy.len(), 4, "every bank-sealed column holds a value");
        assert!(legacy.iter().all(|s| *s == bank), "{legacy:?}");
        assert_readable(&store, &bank);
    }

    let store = open(&dyn_kms);
    let moved = slots(&store, &bank);
    assert!(
        moved.iter().all(|s| *s == bank_key_slot(&bank)),
        "{moved:?}"
    );
    assert_readable(&store, &bank);
    let after_first = sealed_values(&store, &bank);
    drop(store);

    let again = open(&dyn_kms);
    assert_eq!(
        sealed_values(&again, &bank),
        after_first,
        "a second open changes nothing"
    );
    assert!(
        !kms.dek_destroyed(&bank).unwrap(),
        "the pass destroys no key"
    );
}

#[test]
fn postgres_erasing_a_subject_whose_id_equals_a_bank_id_leaves_that_bank_usable() {
    let _guard = crate::lock_pg_test();
    let store = open(&(Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>));
    let bank = unique("pg-bank-shared-id");
    let other_bank = unique("pg-bank-other");
    write_bank(&store, &bank);
    store
        .create_memory_item(
            &memory_item(&other_bank, &unique("pg-item"), &bank),
            "tester",
        )
        .unwrap();
    store
        .erase_subject(&spec(&other_bank, &bank, &unique("pg-req")))
        .unwrap();

    assert_readable(&store, &bank);
    let mut next = persona_with_context(&bank);
    next.value = "after the erasure".into();
    next.as_of = "2026-07-01T00:00:00Z".into();
    store
        .put_stable_entry(&next, "agent")
        .expect("the bank stays writable");
    let doc = store.get_persona_document(&bank).unwrap();
    assert_eq!(doc.stable[0].value, "after the erasure");
}
