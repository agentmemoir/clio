// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite tests of the journal payload
//! slot: a row an earlier build sealed under the fixed `sync-journal` slot or
//! a generated belief subject moves at open to its payload's slot, a row of a
//! real subject named `sync-journal` stays, and a row that cannot be opened
//! is left as it is.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::SyncJournalRow;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms, composite_row_id};
use crate::journal_seal::{JOURNAL_FIELD, journal_seal_slot};
use crate::sqlite::SqliteStore;
use crate::sync_store::SyncStore;
use crate::test_unique::{scratch_dir, unique};
use serde_json::{Value, json};
use std::sync::Arc;

/// A server-sealed journal row whose payload is sealed under `slot`.
pub(crate) fn sealed_row(
    kms: &dyn DekProvider,
    bank: &str,
    mutation_id: &str,
    slot: &str,
    payload: &Value,
) -> SyncJournalRow {
    let bytes = serde_json::to_vec(payload).unwrap();
    let sealed = kms
        .encrypt(
            JOURNAL_FIELD,
            &composite_row_id(&[bank, mutation_id]),
            slot,
            &bytes,
        )
        .unwrap();
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: mutation_id.into(),
        bank_id: bank.into(),
        entity_kind: "persona".into(),
        entity_id: format!("entity-{mutation_id}"),
        op: "upsert".into(),
        transaction_time: "2026-09-10T00:00:00Z".into(),
        device_id: "dev-a".into(),
        content_hash: format!("hash-{mutation_id}"),
        content_sealed: Some(sealed.to_storage_string()),
        client_encrypted: false,
        admission_receipt: None,
        created_at: "2026-09-10T00:00:00Z".into(),
        copy_owner: None,
    }
}

/// The slot a sealed journal value names.
pub(crate) fn slot_of(sealed: &str) -> String {
    CiphertextEnvelope::from_storage_string(sealed)
        .unwrap()
        .subject_id
}

/// Open a sealed journal value of one row.
pub(crate) fn open_row(
    kms: &dyn DekProvider,
    bank: &str,
    mutation_id: &str,
    sealed: &str,
) -> Value {
    let envelope = CiphertextEnvelope::from_storage_string(sealed).unwrap();
    let bytes = kms
        .decrypt(
            JOURNAL_FIELD,
            &composite_row_id(&[bank, mutation_id]),
            &envelope,
        )
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn sealed_of(store: &SqliteStore, bank: &str, mutation_id: &str) -> String {
    store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT content_sealed FROM sync_mutations \
                     WHERE bank_id = ?1 AND sync_mutation_id = ?2",
                    [bank, mutation_id],
                    |r| r.get(0),
                )
                .unwrap())
        })
        .unwrap()
}

#[test]
fn the_slot_is_the_payload_subject_its_keyed_form_or_the_bank_slot() {
    let kms = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>).unwrap();
    let kms = kms.as_ref();
    let slot =
        |content: &serde_json::Value| journal_seal_slot(kms, &store, "bank-a", content).unwrap();
    let own = |subject: &str| crate::subject_bank_slot(kms, "bank-a", subject).unwrap();
    let generated =
        json!({"id": "bel-1", "subject_id": "belief:likes tea", "proposition": "likes tea"});
    assert_eq!(slot(&generated), own("belief:bel-1"));
    let real = json!({"id": "bel-2", "subject_id": "belief:tea", "proposition": "likes tea"});
    assert_eq!(slot(&real), own("belief:tea"));
    let nested = json!({"item": {"subject_id": "alice"}});
    assert_eq!(slot(&nested), own("alice"));
    let persona = json!({"attr_key": "tone"});
    assert_eq!(slot(&persona), crate::bank_slot(kms, "bank-a").unwrap());
}

#[test]
fn a_row_without_a_subject_moves_off_the_fixed_slot_at_open() {
    let dir = scratch_dir("journal-fixed");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-journal");
    let persona = json!({"attr_key": "tone", "value": "dry"});
    let named = json!({"subject_id": "sync-journal", "id": "i-1"});
    {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        for (id, payload) in [("m-persona", &persona), ("m-named", &named)] {
            let row = sealed_row(kms.as_ref(), &bank, id, "sync-journal", payload);
            store.journal_append(&row).unwrap();
        }
    }

    let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    let moved = sealed_of(&store, &bank, "m-persona");
    assert_eq!(
        slot_of(&moved),
        crate::bank_slot(kms.as_ref(), &bank).unwrap()
    );
    let kept = sealed_of(&store, &bank, "m-named");
    assert_eq!(slot_of(&kept), "sync-journal", "a subject's own row stays");
    // Erasing the subject named `sync-journal` leaves the bank's copy readable.
    kms.destroy_dek("sync-journal").unwrap();
    assert_eq!(open_row(kms.as_ref(), &bank, "m-persona", &moved), persona);
    drop(store);

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert_eq!(
        sealed_of(&store, &bank, "m-persona"),
        moved,
        "a second open changes nothing"
    );
    assert_eq!(sealed_of(&store, &bank, "m-named"), kept);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_generated_belief_row_moves_to_the_keyed_subject_at_open() {
    let dir = scratch_dir("journal-belief");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-journal-belief");
    let proposition = unique("likes green tea");
    let text_subject = format!("belief:{proposition}");
    let payload = json!({"id": "bel-j1", "subject_id": text_subject, "proposition": proposition});
    {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let row = sealed_row(kms.as_ref(), &bank, "m-belief", &text_subject, &payload);
        store.journal_append(&row).unwrap();
    }

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    let sealed = sealed_of(&store, &bank, "m-belief");
    assert_eq!(slot_of(&sealed), "belief:bel-j1");
    assert!(
        !sealed.contains(&proposition),
        "the envelope holds no proposition text"
    );
    assert_eq!(open_row(kms.as_ref(), &bank, "m-belief", &sealed), payload);
    kms.destroy_dek("belief:bel-j1").unwrap();
    let envelope = CiphertextEnvelope::from_storage_string(&sealed).unwrap();
    let row_id = composite_row_id(&[&bank, "m-belief"]);
    assert!(
        kms.decrypt(JOURNAL_FIELD, &row_id, &envelope).is_err(),
        "erasing the keyed subject reaches the journal copy"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_row_whose_key_was_destroyed_stays_as_it_is() {
    let dir = scratch_dir("journal-shredded");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-journal-shredded");
    let sealed = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let row = sealed_row(
            kms.as_ref(),
            &bank,
            "m-gone",
            "sync-journal",
            &json!({"k": 1}),
        );
        store.journal_append(&row).unwrap();
        row.content_sealed.unwrap()
    };
    kms.destroy_dek("sync-journal").unwrap();

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert_eq!(sealed_of(&store, &bank, "m-gone"), sealed);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}
