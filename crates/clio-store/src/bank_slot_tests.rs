// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of bank slot names: they carry
//! the key store's tag, a read names none before the tag exists, and an
//! erasure is refused only for a slot of this store.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::dek::LocalDevKms;
use clio_types::BANK_KEY_SLOT_PREFIX;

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
