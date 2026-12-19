// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres belief lookup by proposition: a
//! stored belief is found by any spelling of its normalized proposition, and a
//! store that holds beliefs fails loudly, in every bank, when the key store has
//! no key for them.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::{DekProvider, LocalDevKms};
use crate::postgres::PostgresStore;
use crate::test_unique::unique;
use clio_types::proposition_key;
use std::sync::Arc;

fn open(kms: Arc<dyn DekProvider>) -> PostgresStore {
    PostgresStore::open(crate::db_url::postgres_url_from_env().as_str(), kms).unwrap()
}

#[test]
fn postgres_a_belief_is_found_by_its_proposition_and_a_lost_key_fails() {
    let _guard = crate::lock_pg_test();
    let bank = unique("pg-bank-lookup");
    let id = unique("pg-bel-lookup");
    let belief = mk_belief(&id, &bank, &unique("pg-subj-lookup"));
    let store = open(Arc::new(LocalDevKms::new()));
    store.create_belief(&belief, "agent").unwrap();
    let found = store
        .find_belief_by_proposition(&bank, &proposition_key("  USER is likely vegetarian"))
        .unwrap()
        .expect("found by its normalized proposition");
    assert_eq!(found.id, id);
    drop(store);

    // Another key store holds no blind-index key.
    let other = open(Arc::new(LocalDevKms::new()));
    // The key is store-wide: an empty bank must not mint a second one.
    assert!(
        other
            .find_belief_by_proposition(&unique("pg-bank-empty"), &proposition_key("anything"))
            .is_err(),
        "an empty bank of that store fails too"
    );
    assert!(
        other
            .find_belief_by_proposition(&bank, &proposition_key(&belief.proposition))
            .is_err(),
        "a lost key must not read as no belief"
    );
}
