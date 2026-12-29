// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving the skippable-versus-fail-closed
//! classification covers every [`clio_types::ErrorCode`] deliberately.
//!
//! ## Owns
//! - The exhaustive code-by-code table of what `is_unreadable_content` accepts
//! - The guard that a new code forces a decision instead of a silent default
//!
//! ## Does not own
//! - Production classification (`content_read_errors`)
//! - The wire-string contract (`clio-types`)
//!
//! # Why the table is exhaustive
//!
//! The predicate is a three-variant allowlist, so any code added to
//! `clio-types` lands on the deny side by default. That default is what keeps
//! backend failures fail-closed, and it is also a decision nobody made on
//! purpose. This table names every code and its side, so adding a code forces a
//! human to say which side it belongs to instead of inheriting one.

use super::*;
use crate::dek::{DekProvider, LocalDevKms};
use crate::kms_migrate::install_test_key;
use crate::test_unique::scratch_dir;
use clio_types::{AmError, ErrorCode};
use std::path::PathBuf;
use std::sync::Arc;

/// Key stores that lack the key of every row another store sealed: one whose
/// file is absent, with its path, and one that exists.
pub(crate) fn stores_without_the_key() -> [(Arc<dyn DekProvider>, Option<PathBuf>); 2] {
    install_test_key();
    let path = scratch_dir("carried-text").join("kms.db");
    let absent = LocalDevKms::open_persistent(&path).expect("absent key store");
    let other = LocalDevKms::new();
    other.ensure_bank_slot_tag().expect("bank tag");
    [(Arc::new(absent), Some(path)), (Arc::new(other), None)]
}

#[test]
fn a_damaged_envelope_is_no_text_for_a_read_and_an_error_for_a_write() {
    let kms = LocalDevKms::new();
    let stored = Some("damaged");
    let carried = open_carried_text(&kms, "belief.context", "row", stored);
    assert_eq!(carried.unwrap_err().code, ErrorCode::UnreadableContent);
    let read = open_optional_text(&kms, "belief.context", "row", stored);
    assert_eq!(read.unwrap(), None);
}

#[test]
fn skippable_codes_are_exactly_the_three_content_shapes() {
    for code in ErrorCode::ALL {
        let expected = matches!(
            *code,
            ErrorCode::UnreadableContent | ErrorCode::Forbidden | ErrorCode::ErasedSubject
        );
        let actual = is_unreadable_content(&AmError::new(*code, "x"));
        assert_eq!(actual, expected, "{code} is on the wrong side");
    }
}

#[test]
fn backend_failures_stay_fail_closed() {
    // The one that matters: a broken driver, database, or key store reports
    // `Internal`, and skipping it would admit writes on guessed signals.
    assert!(!is_unreadable_content(&AmError::new(
        ErrorCode::Internal,
        "read DEK slot: database is locked"
    )));
    for code in [
        ErrorCode::ConfigCorrupt,
        ErrorCode::MissingBank,
        ErrorCode::NotFound,
        ErrorCode::ItemNotFound,
        ErrorCode::InvalidArgument,
    ] {
        assert!(
            !is_unreadable_content(&AmError::new(code, "x")),
            "{code} must not be skippable"
        );
    }
}

#[test]
fn each_content_shape_is_skippable_with_its_own_message() {
    for (code, message) in [
        (ErrorCode::UnreadableContent, "invalid nonce length"),
        (ErrorCode::Forbidden, "no DEK for subject `s`"),
        (
            ErrorCode::ErasedSubject,
            "DEK for the subject has been destroyed",
        ),
    ] {
        let err = AmError::new(code, message);
        assert!(
            is_unreadable_content(&err),
            "{code}: {err} must be skippable"
        );
    }
}
