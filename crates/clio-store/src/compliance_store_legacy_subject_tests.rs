// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a subject id an earlier build stored with the
//! bank-slot prefix stays erasable, and that the erasure reaches only that
//! subject's key and never a bank's own key, on SQLite and Postgres.
//!
//! ## Owns
//! - End-to-end erasure of a prefixed subject id on both backends
//! - The refusal of an erasure that names this key store's bank slot
//!
//! ## Does not own
//! - The subject-id rules (`clio_types::subject`)
//! - The bank slot name (`bank_slot`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::BatchStore;
use crate::compliance_store::ComplianceStore;
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::{opaque_write, persona_with_context, spec};
use crate::persona_store::PersonaStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{BANK_KEY_SLOT_PREFIX, ErrorCode};
use std::sync::Arc;

trait Backend: Store + BatchStore + ComplianceStore + PersonaStore {
    fn sql(&self, sql: &str);
}

impl Backend for crate::sqlite::SqliteStore {
    fn sql(&self, sql: &str) {
        self.test_execute(sql).expect("raw SQL");
    }
}

impl Backend for crate::postgres::PostgresStore {
    fn sql(&self, sql: &str) {
        self.test_execute(sql).expect("raw SQL");
    }
}

/// An earlier build stored an item whose subject id starts with the bank-slot
/// prefix and names a bank (the slot name an untagged bank slot would have).
/// Its erasure succeeds, destroys that subject's key, and leaves the named
/// bank's own key and persona untouched. The item lives in another bank,
/// because an erasure purges the persona context of the banks it touches.
fn a_prefixed_subject_is_erased_and_the_bank_keeps_its_key(
    store: &dyn Backend,
    kms: &dyn DekProvider,
) {
    let bank = unique("bank-legacy");
    let other = unique("bank-items");
    store
        .put_stable_entry(&persona_with_context(&bank), "agent")
        .expect("persona write");
    let bank_slot = crate::bank_slot(kms, &bank).unwrap();

    let legacy = format!("{BANK_KEY_SLOT_PREFIX}{bank}");
    let temp = unique("legacy-tmp");
    let id = unique("item-legacy");
    let cipher = kms
        .encrypt("item.content", &id, &legacy, b"legacy body")
        .expect("seal under the old subject")
        .to_storage_string();
    store
        .apply_batch(&[opaque_write(&other, &id, &temp, &cipher)])
        .expect("item write");
    // The id a validated write can no longer store.
    store.sql(&format!(
        "UPDATE items SET subject_id = '{legacy}' WHERE id = '{id}'"
    ));
    store.sql(&format!(
        "UPDATE subject_keys SET subject_id = '{legacy}' WHERE subject_id = '{temp}'"
    ));

    let request = unique("req-legacy");
    store
        .erase_subject(&spec(&other, &legacy, &request))
        .expect("an earlier build's subject stays erasable");

    assert!(kms.dek_destroyed(&legacy).unwrap(), "its key is destroyed");
    assert_eq!(store.read_tombstones(&other, &request).unwrap().len(), 1);
    let erased = kms
        .decrypt(
            "item.content",
            &id,
            &crate::CiphertextEnvelope::from_storage_string(&cipher).unwrap(),
        )
        .expect_err("the old subject's content no longer opens");
    assert_eq!(erased.code, ErrorCode::ErasedSubject);
    assert!(
        !kms.dek_destroyed(&bank_slot).unwrap(),
        "the bank key stays"
    );
    let doc = store.get_persona_document(&bank).unwrap();
    assert_eq!(doc.stable[0].value, "stable value");
    assert_eq!(
        doc.stable[0].context.as_deref(),
        Some("another subject's persona context"),
        "the bank's persona still opens"
    );

    for own in [bank_slot.clone(), bank_slot.to_uppercase()] {
        let err = store
            .erase_subject(&spec(&bank, &own, &unique("req-bank")))
            .expect_err("the bank's own slot is not a subject");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    }
    assert!(!kms.dek_destroyed(&bank_slot).unwrap());
}

#[test]
fn sqlite_a_prefixed_subject_is_erased_and_the_bank_keeps_its_key() {
    let kms = Arc::new(LocalDevKms::new());
    let store =
        crate::sqlite::SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>)
            .expect("store");
    a_prefixed_subject_is_erased_and_the_bank_keeps_its_key(&store, kms.as_ref());
}

#[test]
fn postgres_a_prefixed_subject_is_erased_and_the_bank_keeps_its_key() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let url = crate::db_url::postgres_url_from_env();
    let store = crate::postgres::PostgresStore::open(
        url.as_str(),
        Arc::clone(&kms) as Arc<dyn DekProvider>,
    )
    .expect("pg");
    a_prefixed_subject_is_erased_and_the_bank_keeps_its_key(&store, kms.as_ref());
}
