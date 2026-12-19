// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres tests of the stored belief
//! identity key: a new belief stores a keyed digest, and a key stored as text by
//! v0.2.3 is rewritten at open and still found.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::{DekProvider, LocalDevKms};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::test_unique::unique;
use clio_types::proposition_key;
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

fn stored_key(store: &PostgresStore, id: &str) -> String {
    store
        .with_client(|c| {
            c.query_one("SELECT proposition_key FROM beliefs WHERE id = $1", &[&id])
                .am("read key")
        })
        .unwrap()
        .get(0)
}

#[test]
fn postgres_a_v0_2_3_text_key_is_rewritten_at_open_and_still_found() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-v023");
    let id = unique("pg-bel-v023");
    let belief = mk_belief(&id, &bank, &unique("pg-subj-v023"));
    {
        let store = open(&kms);
        store.create_belief(&belief, "agent").unwrap();
        let keyed = stored_key(&store, &id);
        assert!(keyed.starts_with("K1:"), "{keyed}");
        assert!(!keyed.contains("vegetarian"), "{keyed}");
        // The form v0.2.3 wrote: the normalized proposition text.
        let text = proposition_key(&belief.proposition);
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE beliefs SET proposition_key = $1 WHERE id = $2",
                    &[&text, &id],
                )
                .am("write the v0.2.3 form")
            })
            .unwrap();
    }

    let store = open(&kms);
    let rewritten = stored_key(&store, &id);
    assert!(rewritten.starts_with("K1:"), "{rewritten}");
    let found = store
        .find_belief_by_proposition(&bank, &proposition_key("USER is likely  vegetarian"))
        .unwrap()
        .expect("the rewritten belief is still found");
    assert_eq!(found.id, id);
    drop(store);
    assert_eq!(
        stored_key(&open(&kms), &id),
        rewritten,
        "a second open changes nothing"
    );
}

#[test]
fn postgres_a_text_row_beside_its_keyed_twin_does_not_refuse_the_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-twin");
    let first = mk_belief(&unique("pg-bel-twin"), &bank, &unique("pg-subj-twin"));
    let mut second = mk_belief(&unique("pg-bel-twin"), &bank, &first.subject_id);
    second.proposition = "another claim".into();
    {
        let store = open(&kms);
        store.create_belief(&first, "agent").unwrap();
        store.create_belief(&second, "agent").unwrap();
        let text = proposition_key(&first.proposition);
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE beliefs SET proposition_key = $1 WHERE id = $2",
                    &[&text, &second.id],
                )
                .am("write the v0.2.3 form")
            })
            .unwrap();
    }
    let store = open(&kms);
    assert_eq!(
        stored_key(&store, &second.id),
        proposition_key(&first.proposition)
    );
    // Leave no text row behind for later opens with another key store.
    store
        .with_client(|c| {
            c.batch_execute(&format!(
                "DELETE FROM belief_confidence_entries WHERE belief_id IN \
                 (SELECT id FROM beliefs WHERE bank_id = '{bank}'); \
                 DELETE FROM beliefs WHERE bank_id = '{bank}'"
            ))
            .am("cleanup")
        })
        .unwrap();
}
