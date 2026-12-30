// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what a canonical slot reads after an
//! erasure, on either backend.
//!
//! ## Owns
//! - A unit of the slot purged by the erasure of one of its sources
//! - The slot of an erased subject
//!
//! ## Does not own
//! - Which row holds a slot otherwise (`canonical_tests`)
//!
//! ## Boundary
//!
//! A new way for an erasure to leave a row of a slot without content should
//! normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::canonical::canonical_tests::{distil, slot_item};
use crate::canonical::{canonical_get, canonical_subject};
use clio_store::{
    ComplianceStore, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store,
    SubjectEraseSpec, lock_pg_test,
};
use clio_types::ErrorCode;
use std::sync::Arc;

fn erase(store: &impl ComplianceStore, key: &str) {
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: "bank",
            subject_id: &canonical_subject(key),
            request_id: key,
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-03-01T00:00:00Z",
            salt: b"salt",
            slot: None,
            banks: None,
        })
        .expect("erase the subject");
}

fn check(store: &(impl Store + ComplianceStore)) {
    let at = "2026-01-01T00:00:00Z";
    for (id, key) in [("value", "slot"), ("source", "other")] {
        let item = slot_item(id, "bank", key, id, at);
        store.create_memory_item(&item, "agent").expect("create");
    }
    distil(store, "unit", "value", &["source"], "2026-01-02T00:00:00Z");
    erase(store, "other");
    for as_of in [None, Some("2026-02-01T00:00:00Z")] {
        let got = canonical_get(store, "bank", "slot", as_of)
            .expect("the slot reads")
            .expect("the slot holds a value");
        assert_eq!(got.item_id, "value", "{as_of:?}");
    }

    erase(store, "slot");
    let error = canonical_get(store, "bank", "slot", None).expect_err("erased");
    assert_eq!(error.code, ErrorCode::ErasedSubject);
}

#[test]
fn sqlite_a_purged_unit_leaves_its_slot_to_the_value() {
    check(&SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store"));
}

#[test]
fn postgres_a_purged_unit_leaves_its_slot_to_the_value() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the purged canonical slot unit") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let kms = Arc::new(LocalDevKms::new());
    check(&PostgresStore::open(schema.url(), kms).expect("store"));
}
