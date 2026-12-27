// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres sync-copy purge directly: a journal row that
//! names an erased record and an owned dead letter in any bank get the erased
//! marker; another subject's copies stay.
//!
//! ## Owns
//! - Postgres coverage for `triple_purge::purge_sync_copies`
//!
//! ## Does not own
//! - The SQLite twin and the shared fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. The purge reaches the dead
//! letters of every bank, so the test counts its rows in a private schema.

use super::purge_sync_copies;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_sync_copies::{KIND_ITEM, SyncErasure};
use crate::erase_test_support::unique;
use crate::migrate::IntoAmError;
use crate::pg_lock::lock_pg_test;
use crate::pg_scoped_schema::ScopedSchema;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow, SyncStore};

fn dead_letter(bank: &str, mutation: &str, subject: &str) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: mutation.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "never applied".into(),
        envelope_json: serde_json::json!({
            "entity_kind": "item",
            "entity_id": "refused",
            "content": {"mode": "plain", "data": {"subject_id": subject, "gist": "secret"}},
        })
        .to_string(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    }
}

#[test]
fn postgres_sync_copy_purge_blanks_named_and_owned_copies_only() {
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let bank = unique("pg-copy-bank");
    let other_bank = unique("pg-copy-other");
    let subject = unique("pg-copy-subj");
    let item = unique("pg-copy-item");
    let mutation = unique("pg-copy-m");
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: mutation.clone(),
            bank_id: bank.clone(),
            entity_kind: "item".into(),
            entity_id: item.clone(),
            op: "upsert".into(),
            transaction_time: "2026-06-02T00:00:00Z".into(),
            device_id: "dev-1".into(),
            content_hash: "hash".into(),
            content_sealed: Some("sealed-secret".into()),
            client_encrypted: true,
            admission_receipt: None,
            created_at: "2026-06-02T00:00:00Z".into(),
            copy_owner: None,
        })
        .expect("journal");
    let owned = unique("pg-copy-owned");
    let kept = unique("pg-copy-kept");
    store
        .dead_letter_open(&dead_letter(&other_bank, &owned, &subject))
        .expect("owned");
    store
        .dead_letter_open(&dead_letter(&other_bank, &kept, "someone-else"))
        .expect("kept");
    let mut erasure = SyncErasure::new(&subject);
    erasure.add(&bank, KIND_ITEM, [item.clone()]);

    let purged = store
        .with_client(|client| {
            let mut tx = client.transaction().am("tx")?;
            let purged = purge_sync_copies(&mut tx, &erasure)?;
            tx.commit().am("commit")?;
            Ok(purged)
        })
        .expect("purge");

    assert_eq!(purged, 2, "one journal row and one dead letter");
    let row = store
        .journal_get(&bank, &mutation)
        .expect("get")
        .expect("row");
    assert_eq!(
        row.content_sealed.as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
    assert!(
        !row.client_encrypted,
        "a blanked row no longer claims client ciphertext"
    );
    let envelopes = store
        .dead_letter_list(&other_bank, DeadLetterStatus::Open, 10)
        .expect("list");
    let find = |id: &str| {
        envelopes
            .iter()
            .find(|r| r.sync_mutation_id == id)
            .expect("row")
            .envelope_json
            .clone()
    };
    assert_eq!(find(&owned), crate::ERASED_SYNC_PAYLOAD);
    assert!(find(&kept).contains("secret"));
}
