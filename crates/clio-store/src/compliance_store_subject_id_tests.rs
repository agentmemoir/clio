// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that writes and erasures share one subject-id rule: an
//! id no erasure could address is never written, and an erasure never reaches
//! a reserved key slot.
//!
//! ## Owns
//! - Coverage for the subject-id rule in `validate_spec` and on the item write
//!
//! ## Does not own
//! - The rule itself (`clio_types::subject`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::dek::{BLIND_INDEX_KEY_SUBJECT, DekProvider, LocalDevKms};
use crate::erase_test_support::{memory_item, spec};
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::ErrorCode;
use std::sync::Arc;

/// An item whose subject is only whitespace is refused at write time, since
/// an erasure request refuses that id and could never remove the item.
#[test]
fn a_whitespace_subject_is_refused_at_write() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store");
    let err = store
        .create_memory_item(&memory_item("b-subject", "i-blank", "   "), "actor")
        .expect_err("a blank subject is refused");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    assert!(
        store
            .get_memory_item("b-subject", "i-blank")
            .unwrap()
            .is_none()
    );
}

/// A released store may hold a subject that shares the reserved slot's prefix;
/// it is still written and erased.
#[test]
fn a_subject_sharing_the_reserved_prefix_is_still_erasable() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store");
    store
        .create_memory_item(
            &memory_item("b-subject", "i-old", "__clio_employee_42"),
            "actor",
        )
        .expect("written");
    store
        .erase_subject(&spec("b-subject", "__clio_employee_42", "req-old"))
        .expect("erased");
}

/// An erasure naming the blind-index key slot is refused before any key is
/// destroyed, and lexical search keeps its key.
#[test]
fn an_erasure_cannot_reach_the_blind_index_key() {
    let kms = Arc::new(LocalDevKms::new());
    let store =
        SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>).expect("store");
    let before = kms.ensure_blind_index_key().expect("the blind-index key");
    let err = store
        .erase_subject(&spec("b-subject", BLIND_INDEX_KEY_SUBJECT, "req-reserved"))
        .expect_err("a reserved slot is not a subject");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    let err = kms
        .ensure_dek(BLIND_INDEX_KEY_SUBJECT)
        .expect_err("a reserved slot is never a subject's key");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    assert_eq!(
        *kms.blind_index_key().expect("the key survives"),
        *before,
        "the blind-index key is unchanged"
    );
}
