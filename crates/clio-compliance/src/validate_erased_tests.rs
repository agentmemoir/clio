// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests reviewer actions on an item whose subject was erased.
//!
//! ## Owns
//! - The refused attestation, and the note of an action that still applies
//!
//! ## Does not own
//! - What the store keeps of a later note (`clio-store`)
//!
//! ## Boundary
//!
//! A change to what a reviewer can do to an erased item should normally update
//! tests here.
//!
//! Test-only. Never compiled into production builds.

use super::validate_test_support::{args, item, store, trail};
use super::{ValidateAction, validate};
use crate::test_unique::unique;
use clio_store::{ComplianceStore, SqliteStore, Store, SubjectEraseSpec};
use clio_types::ErrorCode;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

/// A store that holds one item of an erased subject.
fn erased_item() -> (SqliteStore, String, String) {
    let store = store();
    let (bank, id, subject) = (unique("b"), unique("itm"), unique("s"));
    store
        .create_memory_item(&item(&id, &bank, &subject), "agent")
        .unwrap();
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: &bank,
            subject_id: &subject,
            request_id: "req-1",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-01-01T00:00:00Z",
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .unwrap();
    (store, bank, id)
}

#[test]
fn an_erased_item_cannot_be_attested() {
    let (store, bank, id) = erased_item();
    let before = trail(&store, &bank, &id);
    let attest = args(
        &store,
        &bank,
        &id,
        ValidateAction::Attest,
        Some("a note"),
        None,
        "unused",
    );
    assert_eq!(
        validate(&attest).unwrap_err().code,
        ErrorCode::ErasedSubject
    );
    assert_eq!(trail(&store, &bank, &id), before, "no row is added");
}

#[test]
fn an_erased_item_is_invalidated_and_discarded_without_the_note() {
    let (store, bank, id) = erased_item();
    for action in [ValidateAction::Invalidate, ValidateAction::Discard] {
        let applied = args(&store, &bank, &id, action, Some("a note"), None, "unused");
        assert!(validate(&applied).unwrap().applied, "{action:?}");
    }
    let rows = format!("{:?}", store.audit_trail(&bank, &id).unwrap().events);
    assert!(
        rows.contains("[erased]") && !rows.contains("a note"),
        "{rows}"
    );
}
