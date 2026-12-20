// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the subject-id rule.
//!
//! ## Owns
//! - Coverage for `validate_subject_id`, `validate_key_slot`, and `bank_key_slot`
//!
//! ## Does not own
//! - The records that call it (their own tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{
    BANK_KEY_SLOT_PREFIX, BLIND_INDEX_KEY_SUBJECT, bank_key_slot, validate_key_slot,
    validate_subject_id,
};
use crate::ErrorCode;

#[test]
fn an_ordinary_subject_id_is_accepted() {
    // A released store may hold a subject that shares the reserved slot's
    // prefix; it must stay erasable.
    for id in [
        "subject-1",
        "alice",
        " padded ",
        "clio_user",
        "__clio_employee_42",
    ] {
        validate_subject_id(id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
    }
}

#[test]
fn an_unerasable_or_reserved_subject_id_is_refused() {
    for id in ["", "   ", "\t\n", BLIND_INDEX_KEY_SUBJECT] {
        let err = validate_subject_id(id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
    }
}

#[test]
fn a_subject_id_that_names_a_bank_slot_is_refused_in_any_case() {
    // A subject that could name a bank's key slot could destroy that bank's
    // persona and summary key when it is erased.
    for id in [
        bank_key_slot("bank-a"),
        BANK_KEY_SLOT_PREFIX.to_owned(),
        BANK_KEY_SLOT_PREFIX.to_uppercase() + "bank-a",
    ] {
        let err = validate_subject_id(&id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
    }
}

#[test]
fn a_bank_id_used_as_a_subject_id_names_another_slot() {
    validate_subject_id("bank-a").expect("a bank id is a valid subject id");
    assert_ne!(bank_key_slot("bank-a"), "bank-a");
}

#[test]
fn a_key_slot_is_a_bank_slot_or_a_valid_subject_id() {
    for slot in [bank_key_slot("bank-a"), "alice".to_owned()] {
        validate_key_slot(&slot).unwrap_or_else(|e| panic!("{slot:?}: {}", e.message));
    }
    for slot in [
        bank_key_slot(""),
        bank_key_slot("  "),
        String::new(),
        BLIND_INDEX_KEY_SUBJECT.to_owned(),
        BANK_KEY_SLOT_PREFIX.to_uppercase() + "bank-a",
    ] {
        let err = validate_key_slot(&slot).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{slot:?}");
    }
}
