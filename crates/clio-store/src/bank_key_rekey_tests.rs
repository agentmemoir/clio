// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite tests of the bank-key rekey: the
//! persona records and summary gists an earlier build sealed under the bank
//! id's key slot move to the bank's own slot at open, a second open changes
//! nothing, a failed pass leaves every row readable and the next open
//! finishes it, and erasing a subject whose id equals a bank id leaves that
//! bank's content readable and writable.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::COLUMNS;
use crate::compliance_store::ComplianceStore;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::{memory_item, persona_with_context, spec};
use crate::memtree_model::MemTreeNodeRecord;
use crate::migrate::IntoAmError;
use crate::persona_store::PersonaStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::test_unique::{scratch_dir, unique};
use clio_types::{AmError, ErrorCode, PersonaPreference, bank_key_slot};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const GIST: &str = "the bank's summary of the move to Lisbon";

pub(super) fn preference(bank: &str) -> PersonaPreference {
    PersonaPreference {
        bank_id: bank.into(),
        key: "brevity_affinity".into(),
        value: 0.5,
        trend: 0.5,
        confidence: None,
        source: "inferred".into(),
        source_ref: None,
        context: Some("preference context".into()),
        admission_score: 0.5,
        as_of: "2026-06-01T00:00:00Z".into(),
    }
}

pub(super) fn node(bank: &str, id: &str) -> MemTreeNodeRecord {
    MemTreeNodeRecord {
        id: id.into(),
        bank_id: bank.into(),
        parent_id: None,
        item_id: None,
        depth: 1,
        interval_start: "2026-06-01T00:00:00Z".into(),
        interval_end: "2026-06-01T00:00:00Z".into(),
        child_ids: vec![],
        summary_gist: Some(GIST.into()),
        dirty: false,
        generation: 0,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "2026-06-01T00:00:00Z".into(),
        updated_at: "2026-06-01T00:00:00Z".into(),
    }
}

/// Every bank-sealed value of one bank as `(column, row id parts, stored)`.
fn sealed_values(
    conn: &rusqlite::Connection,
    bank: &str,
) -> Vec<(&'static str, Vec<String>, String)> {
    let mut out = Vec::new();
    for column in &COLUMNS {
        let parts = if column.parts.is_empty() {
            String::new()
        } else {
            format!(", {}", column.parts)
        };
        let sql = format!(
            "SELECT {col}, id, bank_id{parts} FROM {table} \
             WHERE {col} IS NOT NULL AND bank_id = ?1",
            col = column.name,
            table = column.table,
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        let width = stmt.column_count();
        let rows: Vec<Vec<String>> = stmt
            .query_map([bank], |r| (0..width).map(|i| r.get(i)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for row in rows {
            let (stored, values) = row.split_first().unwrap();
            out.push((column.name, values.to_vec(), stored.clone()));
        }
    }
    out
}

/// The slot name each stored value of one bank is sealed under.
fn slots(store: &SqliteStore, bank: &str) -> Vec<String> {
    let values = store
        .with_conn(|conn| Ok(sealed_values(conn, bank)))
        .unwrap();
    values
        .iter()
        .map(|(_, _, stored)| {
            CiphertextEnvelope::from_storage_string(stored)
                .unwrap()
                .subject_id
        })
        .collect()
}

/// Seal every bank value of one bank again the way an earlier build did:
/// under the slot the bank id names, bound to the same field and row. The
/// tables and their writes are otherwise unchanged since that build.
fn seal_as_earlier_build(store: &SqliteStore, kms: &dyn DekProvider, bank: &str) {
    store
        .with_conn(|conn| {
            for (column_name, values, stored) in sealed_values(conn, bank) {
                let column = COLUMNS
                    .iter()
                    .find(|c| c.name == column_name && stored_in(conn, c, &values[0]))
                    .unwrap();
                let row_id = (column.row_id)(&values);
                let envelope = CiphertextEnvelope::from_storage_string(&stored).unwrap();
                let plain = kms.decrypt(column.field, &row_id, &envelope).unwrap();
                let legacy = kms
                    .encrypt(column.field, &row_id, bank, &plain)
                    .unwrap()
                    .to_storage_string();
                conn.execute(
                    &format!(
                        "UPDATE {} SET {} = ?1 WHERE id = ?2",
                        column.table, column.name
                    ),
                    rusqlite::params![legacy, values[0]],
                )
                .am("seal as an earlier build")?;
            }
            Ok(())
        })
        .unwrap();
}

/// Whether row `id` lives in `column`'s table (two columns share a name).
fn stored_in(conn: &rusqlite::Connection, column: &super::Column, id: &str) -> bool {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {} WHERE id = ?1", column.table),
        [id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

/// Write one bank's persona records and a summary gist with this build.
fn write_bank(store: &SqliteStore, bank: &str) {
    store
        .put_stable_entry(&persona_with_context(bank), "agent")
        .unwrap();
    store
        .put_preference_state(&preference(bank), "agent")
        .unwrap();
    store
        .upsert_memtree_node(&node(bank, &unique("node-rekey")))
        .unwrap();
}

/// The bank's content reads back in full.
fn assert_readable(store: &SqliteStore, bank: &str) {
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
fn content_an_earlier_build_sealed_under_the_bank_id_moves_at_open() {
    let dir = scratch_dir("bank-rekey");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-rekey");
    {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        write_bank(&store, &bank);
        seal_as_earlier_build(&store, kms.as_ref(), &bank);
        let legacy = slots(&store, &bank);
        assert_eq!(legacy.len(), 4, "every bank-sealed column holds a value");
        assert!(legacy.iter().all(|s| *s == bank), "{legacy:?}");
        assert_readable(&store, &bank);
    }

    let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    let moved = slots(&store, &bank);
    assert!(
        moved.iter().all(|s| *s == bank_key_slot(&bank)),
        "{moved:?}"
    );
    assert_readable(&store, &bank);
    let after_first = store.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap();
    drop(store);

    let again = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    assert_eq!(
        again.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap(),
        after_first,
        "a second open changes nothing"
    );
    // The bank id's slot can be a data subject's key: the pass keeps it.
    assert!(!kms.dek_destroyed(&bank).unwrap());
    assert!(kms.diagnose_masked(&bank).contains("status=active"));
    drop(again);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_value_whose_key_was_destroyed_is_left_as_it_is() {
    let dir = scratch_dir("bank-rekey-shred");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-rekey-shred");
    let before = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        write_bank(&store, &bank);
        seal_as_earlier_build(&store, kms.as_ref(), &bank);
        store.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap()
    };
    // What an earlier build's erasure of a subject named like the bank did.
    kms.destroy_dek(&bank).unwrap();

    let store = SqliteStore::open(&path, dyn_kms).expect("the store still opens");
    assert_eq!(
        store.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap(),
        before
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

/// A key store that fails to seal under a bank slot while `fail` is set.
struct BankSealFails {
    inner: LocalDevKms,
    fail: AtomicBool,
}

impl DekProvider for BankSealFails {
    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.inner.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.inner.ensure_blind_index_key()
    }
    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        if self.fail.load(Ordering::SeqCst)
            && subject_id.starts_with(clio_types::BANK_KEY_SLOT_PREFIX)
        {
            return Err(AmError::new(ErrorCode::Internal, "key store unavailable"));
        }
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        self.inner.decrypt(field, row_id, envelope)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

#[test]
fn a_failed_pass_leaves_every_value_readable_and_the_next_open_finishes() {
    let dir = scratch_dir("bank-rekey-fail");
    let path = dir.join("clio.db");
    let kms = Arc::new(BankSealFails {
        inner: LocalDevKms::new(),
        fail: AtomicBool::new(false),
    });
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-rekey-fail");
    let before = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        write_bank(&store, &bank);
        seal_as_earlier_build(&store, kms.as_ref(), &bank);
        store.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap()
    };

    kms.fail.store(true, Ordering::SeqCst);
    let Err(err) = SqliteStore::open(&path, Arc::clone(&dyn_kms)) else {
        panic!("the pass fails");
    };
    assert_eq!(err.code, ErrorCode::Internal);
    kms.fail.store(false, Ordering::SeqCst);

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    let moved = slots(&store, &bank);
    assert!(
        moved.iter().all(|s| *s == bank_key_slot(&bank)),
        "{moved:?}"
    );
    assert_ne!(
        store.with_conn(|c| Ok(sealed_values(c, &bank))).unwrap(),
        before
    );
    assert_readable(&store, &bank);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn erasing_a_subject_whose_id_equals_a_bank_id_leaves_that_bank_usable() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let bank = unique("bank-shared-id");
    let other_bank = unique("bank-other");
    write_bank(&store, &bank);
    // A data subject named like the bank, with memories in another bank.
    store
        .create_memory_item(&memory_item(&other_bank, &unique("item"), &bank), "tester")
        .unwrap();
    store
        .erase_subject(&spec(&other_bank, &bank, &unique("req")))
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
