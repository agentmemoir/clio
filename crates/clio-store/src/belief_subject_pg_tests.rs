// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres test of the generated belief
//! subject move: a belief v0.2.3 stored without `subject_id` moves at open to
//! the subject `belief:<belief id>`, which holds no proposition text, reads back whole, stays
//! erasable, and a second open changes nothing.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::spec;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use clio_types::proposition_key;
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

fn stored(store: &PostgresStore, id: &str) -> (String, String, String) {
    let row = store
        .with_client(|c| {
            c.query_one(
                "SELECT subject_id, proposition_key, proposition_ciphertext \
                 FROM beliefs WHERE id = $1",
                &[&id],
            )
            .am("read belief")
        })
        .unwrap();
    (row.get(0), row.get(1), row.get(2))
}

fn has_key_row(store: &PostgresStore, subject: &str) -> bool {
    store
        .with_client(|c| {
            c.query_one(
                "SELECT COUNT(*)::bigint FROM subject_keys WHERE subject_id = $1",
                &[&subject],
            )
            .am("read key rows")
        })
        .unwrap()
        .get::<_, i64>(0)
        == 1
}

#[test]
fn postgres_a_belief_stored_without_a_subject_moves_to_a_keyed_subject_at_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-gen");
    let mut belief = mk_belief(&unique("pg-bel-gen"), &bank, "");
    // The v0.2.3 form: subject `belief:<proposition as written>`, sealed
    // under that subject's key, and the normalized text as identity key.
    belief.proposition = format!("{} {}", belief.proposition, unique("n"));
    belief.subject_id = format!("belief:{}", belief.proposition);
    belief.context = Some("said over lunch".into());
    {
        let store = open(&dyn_kms);
        store.create_belief(&belief, "agent").unwrap();
        let text = proposition_key(&belief.proposition);
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE beliefs SET proposition_key = $1 WHERE id = $2",
                    &[&text, &belief.id],
                )
                .am("write the v0.2.3 form")
            })
            .unwrap();
    }

    let store = open(&dyn_kms);
    let (subject, key, cipher) = stored(&store, &belief.id);
    assert_eq!(subject, format!("belief:{}", belief.id));
    assert!(key.starts_with("K1:"), "{key}");
    let envelope = CiphertextEnvelope::from_storage_string(&cipher).unwrap();
    assert_eq!(envelope.subject_id, subject);
    assert!(has_key_row(&store, &subject));
    assert!(
        !has_key_row(&store, &belief.subject_id),
        "no row holds the text"
    );
    let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
    assert_eq!(read.proposition, belief.proposition);
    assert_eq!(read.context.as_deref(), Some("said over lunch"));
    drop(store);

    let store = open(&dyn_kms);
    assert_eq!(
        stored(&store, &belief.id),
        (subject.clone(), key, cipher),
        "a second open changes nothing"
    );
    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-req")))
        .unwrap();
    assert!(kms.dek_destroyed(&subject).unwrap());
    assert!(!matches!(store.get_belief(&bank, &belief.id), Ok(Some(_))));
}

#[test]
fn postgres_a_belief_erased_before_the_move_leaves_no_text_key_row() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-erased");
    let mut belief = mk_belief(&unique("pg-bel-erased"), &bank, "");
    belief.proposition = format!("{} {}", belief.proposition, unique("n"));
    belief.subject_id = format!("belief:{}", belief.proposition);
    {
        let store = open(&kms);
        store.create_belief(&belief, "agent").unwrap();
        store
            .erase_subject(&spec(&bank, &belief.subject_id, &unique("pg-req")))
            .unwrap();
        assert!(has_key_row(&store, &belief.subject_id));
    }

    let store = open(&kms);
    assert!(!has_key_row(&store, &belief.subject_id));
    assert!(store.subject_is_shredded(&belief.subject_id).unwrap());
    assert!(store.create_belief(&belief, "agent").is_err());
}
