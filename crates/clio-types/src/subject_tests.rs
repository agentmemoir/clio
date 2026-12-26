// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the subject-id rule.
//!
//! ## Owns
//! - Coverage for `validate_subject_id`, `validate_erasure_subject_id`,
//!   `validate_key_slot`, `bank_key_slot`, `names_bank_slot`,
//!   `subject_bank_key_slot`, `names_subject_bank_slot`, and
//!   `subject_bank_slot_pair`
//!
//! ## Does not own
//! - The records that call it (their own tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{
    BANK_KEY_SLOT_PREFIX, BLIND_INDEX_KEY_SUBJECT, SUBJECT_BANK_KEY_SLOT_PREFIX, bank_key_slot,
    names_bank_slot, names_subject_bank_slot, subject_bank_key_slot, subject_bank_slot_pair,
    validate_erasure_subject_id, validate_key_slot, validate_subject_id,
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
        bank_key_slot("t1", "bank-a"),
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
    assert_ne!(bank_key_slot("t1", "bank-a"), "bank-a");
}

#[test]
fn an_erasure_accepts_an_id_an_earlier_build_stored_with_the_prefix() {
    // An earlier build accepted these ids, so their subjects stay erasable.
    for id in [
        BANK_KEY_SLOT_PREFIX.to_owned() + "bank-a",
        BANK_KEY_SLOT_PREFIX.to_uppercase() + "bank-a",
        BANK_KEY_SLOT_PREFIX.to_owned(),
        "alice".to_owned(),
    ] {
        validate_erasure_subject_id(&id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
    }
    for id in ["", "   ", BLIND_INDEX_KEY_SUBJECT] {
        let err = validate_erasure_subject_id(id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
    }
}

#[test]
fn only_a_slot_with_the_store_tag_names_its_bank_slot() {
    let own = bank_key_slot("t1", "bank-a");
    assert!(names_bank_slot("t1", &own));
    assert!(names_bank_slot("t1", &own.to_uppercase()));
    assert!(names_bank_slot("t1", &bank_key_slot("t1", "")));
    for other in [
        bank_key_slot("t2", "bank-a"),
        BANK_KEY_SLOT_PREFIX.to_owned() + "bank-a",
        BANK_KEY_SLOT_PREFIX.to_owned(),
        "bank-a".to_owned(),
    ] {
        assert!(!names_bank_slot("t1", &other), "{other:?}");
    }
}

#[test]
fn a_key_slot_is_a_bank_slot_or_a_valid_subject_id() {
    for slot in [bank_key_slot("t1", "bank-a"), "alice".to_owned()] {
        validate_key_slot(&slot).unwrap_or_else(|e| panic!("{slot:?}: {}", e.message));
    }
    for slot in [
        bank_key_slot("t1", ""),
        bank_key_slot("t1", "  "),
        bank_key_slot("", "bank-a"),
        BANK_KEY_SLOT_PREFIX.to_owned() + "bank-a",
        String::new(),
        BLIND_INDEX_KEY_SUBJECT.to_owned(),
        BANK_KEY_SLOT_PREFIX.to_uppercase() + "bank-a",
    ] {
        let err = validate_key_slot(&slot).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{slot:?}");
    }
}

#[test]
fn two_different_pairs_never_give_one_slot_name() {
    // The ids hold the separator, and text that reads as a length.
    let pairs = [
        ("a", "b"),
        ("b", "a"),
        ("ab", "c"),
        ("a", "bc"),
        ("a:b", "c"),
        ("a", "b:c"),
        ("a:1:b", "c"),
        ("1:a", "c"),
        ("é", "c"),
    ];
    let names: std::collections::BTreeSet<String> = pairs
        .iter()
        .map(|(bank, subject)| subject_bank_key_slot("t1", bank, subject))
        .collect();
    assert_eq!(names.len(), pairs.len(), "{names:?}");
}

#[test]
fn only_a_slot_with_the_store_tag_names_its_pair_slot() {
    let own = subject_bank_key_slot("t1", "bank-a", "alice");
    assert!(names_subject_bank_slot("t1", &own));
    assert!(names_subject_bank_slot("t1", &own.to_uppercase()));
    for bank_id in ["", "  "] {
        let slot = subject_bank_key_slot("t1", bank_id, "alice");
        assert!(names_subject_bank_slot("t1", &slot), "{slot:?}");
        validate_key_slot(&slot).unwrap_or_else(|e| panic!("{slot:?}: {}", e.message));
    }
    assert!(!names_bank_slot("t1", &own));
    for other in [
        subject_bank_key_slot("t2", "bank-a", "alice"),
        bank_key_slot("t1", "bank-a"),
        SUBJECT_BANK_KEY_SLOT_PREFIX.to_owned() + "bank-a",
        "alice".to_owned(),
    ] {
        assert!(!names_subject_bank_slot("t1", &other), "{other:?}");
    }
}

/// A slot name gives its bank and subject under any store's tag, while an id that
/// only starts with the prefix gives none.
#[test]
fn a_pair_slot_name_gives_its_bank_and_subject() {
    let pair = Some(("bank:a", "alice:b"));
    let own = subject_bank_key_slot("t1", "bank:a", "alice:b");
    for tag in [None, Some("t1"), Some("t2")] {
        assert_eq!(subject_bank_slot_pair(tag, &own), pair, "{tag:?}");
    }
    let shouted = own.replace(
        SUBJECT_BANK_KEY_SLOT_PREFIX,
        &SUBJECT_BANK_KEY_SLOT_PREFIX.to_uppercase(),
    );
    assert_eq!(subject_bank_slot_pair(None, &shouted), pair);
    // Only the store's own tag tells where a tag with a colon, or a blank one,
    // ends.
    for tag in ["t:x", ""] {
        let slot = subject_bank_key_slot(tag, "bank:a", "alice:b");
        assert_eq!(subject_bank_slot_pair(Some(tag), &slot), pair, "{tag:?}");
        assert_eq!(subject_bank_slot_pair(None, &slot), None, "{tag:?}");
    }
    for other in [
        bank_key_slot("t1", "bank-a"),
        SUBJECT_BANK_KEY_SLOT_PREFIX.to_owned() + "bank-a",
        SUBJECT_BANK_KEY_SLOT_PREFIX.to_owned() + "t1:1:bank: ",
        "alice".to_owned(),
    ] {
        assert_eq!(subject_bank_slot_pair(None, &other), None, "{other:?}");
    }
}

#[test]
fn a_subject_id_with_the_shape_of_a_pair_slot_is_refused_on_write() {
    for id in [
        subject_bank_key_slot("t1", "bank-a", "alice"),
        subject_bank_key_slot("t1", "é:1", "a:b"),
        subject_bank_key_slot("t1", "bank-a", "alice").to_uppercase(),
        subject_bank_key_slot("t1", "", "alice"),
        subject_bank_key_slot("t1", "  ", "alice"),
    ] {
        let err = validate_subject_id(&id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
        // The erasure rule accepts it; the store refuses its own slots.
        validate_erasure_subject_id(&id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
    }
    validate_key_slot(&subject_bank_key_slot("t1", "é:1", "a:b")).expect("a key slot");
}

#[test]
fn an_id_that_only_starts_with_the_pair_prefix_stays_a_subject_id() {
    for rest in [
        "",
        "alice",
        "t1:alice",
        "t1:x:b:alice",
        "t1:9:b:alice",
        "t1:1:bank:alice",
        "t1:1:é:alice",
        ":1:b:alice",
        "t1:+1:b:alice",
        "t1:01:b:alice",
        "t1:00::alice",
        "t1:1:b:",
        "t1:1:b: ",
    ] {
        let id = SUBJECT_BANK_KEY_SLOT_PREFIX.to_owned() + rest;
        // Also with this store's own tag: the store erases what it can write.
        assert!(!names_subject_bank_slot("t1", &id), "{id:?}");
        for rule in [
            validate_subject_id,
            validate_erasure_subject_id,
            validate_key_slot,
        ] {
            rule(&id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
        }
    }
}
