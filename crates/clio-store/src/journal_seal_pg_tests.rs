// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres test of the journal payload
//! slot: rows an earlier build sealed under the fixed `sync-journal` slot or
//! a generated belief subject move at open to their payload's slot, and a row
//! of a real subject named `sync-journal` stays.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{DekProvider, LocalDevKms};
use crate::journal_seal::journal_seal_tests::{open_row, sealed_row, slot_of};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use serde_json::json;
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

fn sealed_of(store: &PostgresStore, bank: &str, mutation_id: &str) -> String {
    store
        .with_client(|c| {
            c.query_one(
                "SELECT content_sealed FROM sync_mutations \
                 WHERE bank_id = $1 AND sync_mutation_id = $2",
                &[&bank, &mutation_id],
            )
            .am("read journal row")
        })
        .unwrap()
        .get(0)
}

#[test]
fn postgres_journal_rows_move_to_their_payload_slot_at_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-journal");
    let proposition = unique("likes green tea");
    let text_subject = format!("belief:{proposition}");
    let persona = json!({"attr_key": "tone", "value": "dry"});
    let named = json!({"subject_id": "sync-journal", "id": "i-1"});
    let belief = json!({"id": "bel-pj1", "subject_id": text_subject, "proposition": proposition});
    {
        let store = open(&dyn_kms);
        for (id, slot, payload) in [
            ("m-persona", "sync-journal", &persona),
            ("m-named", "sync-journal", &named),
            ("m-belief", text_subject.as_str(), &belief),
        ] {
            let row = sealed_row(kms.as_ref(), &bank, id, slot, payload);
            store.journal_append(&row).unwrap();
        }
    }

    let store = open(&dyn_kms);
    let moved = sealed_of(&store, &bank, "m-persona");
    assert_eq!(
        slot_of(&moved),
        crate::bank_slot(kms.as_ref(), &bank).unwrap()
    );
    assert_eq!(
        slot_of(&sealed_of(&store, &bank, "m-named")),
        "sync-journal"
    );
    let keyed = sealed_of(&store, &bank, "m-belief");
    assert_eq!(slot_of(&keyed), "belief:bel-pj1");
    assert!(!keyed.contains(&proposition));
    kms.destroy_dek("sync-journal").unwrap();
    assert_eq!(open_row(kms.as_ref(), &bank, "m-persona", &moved), persona);
    drop(store);

    let store = open(&dyn_kms);
    assert_eq!(
        sealed_of(&store, &bank, "m-persona"),
        moved,
        "a second open changes nothing"
    );
}
