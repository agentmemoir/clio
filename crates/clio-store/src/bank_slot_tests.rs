// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of a bank's slot names: they carry
//! the key store's tag, a read names none before the tag exists, and a write or
//! an erasure is refused only for a slot of this store.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::compliance_store::ComplianceStore;
use crate::dek::LocalDevKms;
use crate::embedding_space::embedding_space_pg_space_tests::item;
use crate::erase_test_support::spec;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::{BANK_KEY_SLOT_PREFIX, SUBJECT_BANK_KEY_SLOT_PREFIX};
use std::sync::Arc;

#[test]
fn a_bank_slot_carries_the_key_store_tag() {
    let kms = LocalDevKms::new();
    assert_eq!(existing_bank_slot(&kms, "bank-a").unwrap(), None);
    let slot = bank_slot(&kms, "bank-a").unwrap();
    let tag = kms
        .bank_slot_tag()
        .unwrap()
        .expect("the write stored a tag");
    assert_eq!(slot, bank_key_slot(&tag, "bank-a"));
    assert_eq!(
        existing_bank_slot(&kms, "bank-a").unwrap().as_deref(),
        Some(slot.as_str())
    );
    assert_ne!(
        bank_slot(&LocalDevKms::new(), "bank-a").unwrap(),
        slot,
        "another key store names another slot"
    );
}

#[test]
fn an_erasure_is_refused_only_for_this_stores_bank_slot() {
    let kms = LocalDevKms::new();
    let old = format!("{BANK_KEY_SLOT_PREFIX}bank-a");
    refuse_bank_slot(&kms, &old).expect("no tag yet, nothing to refuse");
    let slot = bank_slot(&kms, "bank-a").unwrap();
    for id in [slot.clone(), slot.to_uppercase()] {
        let err = refuse_bank_slot(&kms, &id).expect_err("a bank slot is not a subject");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id}");
    }
    for id in [old.as_str(), "alice", "bank-a"] {
        refuse_bank_slot(&kms, id).unwrap_or_else(|e| panic!("{id}: {}", e.message));
    }
}

#[test]
fn an_erasure_is_refused_for_this_stores_pair_slot_which_the_key_store_takes() {
    let kms = LocalDevKms::new();
    let slot = subject_bank_slot(&kms, "bank-a", "alice").unwrap();
    let tag = kms
        .bank_slot_tag()
        .unwrap()
        .expect("the write stored a tag");
    assert_eq!(slot, subject_bank_key_slot(&tag, "bank-a", "alice"));
    for id in [slot.clone(), slot.to_uppercase()] {
        let err = refuse_bank_slot(&kms, &id).expect_err("a pair slot is not a subject");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id}");
    }
    let other = subject_bank_slot(&LocalDevKms::new(), "bank-a", "alice").unwrap();
    refuse_bank_slot(&kms, &other).expect("another key store's slot name");
    kms.ensure_dek(&slot).expect("a key slot");
}

#[test]
fn a_write_and_an_erasure_refuse_a_pair_slot_and_take_a_bare_prefix_id() {
    let kms = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>).unwrap();
    let slot = subject_bank_slot(kms.as_ref(), "bank-a", "alice").unwrap();
    let mut written = item("item-pair", "bank-a");
    written.subject_id.clone_from(&slot);
    let err = store
        .create_memory_item(&written, "actor")
        .expect_err("the write is refused");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    let err = store
        .erase_subject(&spec("bank-a", &slot, "req-slot"))
        .expect_err("the erasure is refused");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);

    // An id that only starts with the prefix is a subject like any other.
    let bare = format!("{SUBJECT_BANK_KEY_SLOT_PREFIX}bank-a:alice");
    written.subject_id.clone_from(&bare);
    store.create_memory_item(&written, "actor").expect("write");
    store
        .erase_subject(&spec("bank-a", &bare, "req-bare"))
        .expect("erasure");
    assert!(kms.dek_destroyed(&bare).unwrap());
}
