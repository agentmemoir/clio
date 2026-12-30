// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the persona repository's shared write helpers:
//! their validation, error mapping, row ids, and seal and open behavior.
//!
//! ## Owns
//! - Direct assertions over the helpers of `persona_store`
//!
//! ## Does not own
//! - Store-backed persona scenarios (see `persona_store_persona_tests`)
//! - Unreadable and unopened contexts (see `persona_store_context_read_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;

#[test]
fn helpers_validate_and_map() {
    persona_require_nonempty("x", "x").unwrap();
    assert_eq!(
        persona_require_nonempty("", "bank_id").unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    let a = unique_persona_id("pse", "b1", "k");
    let b = unique_persona_id("pse", "b1", "k");
    assert_ne!(a, b);
    assert!(a.starts_with("pse-b1-k"));
    map_persona_insert(Ok(1)).unwrap();
    assert_eq!(
        map_persona_insert(Err("UNIQUE constraint failed".into()))
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        map_persona_insert(Err("duplicate key value".into()))
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        map_persona_insert(Err("disk full".into()))
            .unwrap_err()
            .code,
        ErrorCode::Internal
    );
    // DEK seal/open roundtrip, plus the non-UTF-8 plaintext boundary.
    let kms = crate::dek::LocalDevKms::new();
    let row = stable_row_id("bank", "key", "2026-01-01", "row-a");
    let cipher = seal_persona_value(&kms, &row, "bank", "plain-value").expect("seal");
    assert_eq!(
        open_persona_value(&kms, &row, &cipher).expect("open"),
        "plain-value"
    );
    let bad = kms
        .encrypt("persona.value", &row, "bank", &[0xFF_u8, 0xFE])
        .expect("encrypt raw bytes")
        .to_storage_string();
    // Non-UTF-8 sealed bytes keep persona's own mapping; only the envelope
    // decode is classified as unreadable content.
    assert_eq!(
        open_persona_value(&kms, &row, &bad).unwrap_err().code,
        ErrorCode::Internal
    );
    assert_eq!(
        open_persona_value(&kms, &row, "not-json").unwrap_err().code,
        ErrorCode::UnreadableContent
    );
    // Optional context seal/open: None stays None, valid round-trips,
    // invalid fails closed, and unreadable ciphertext opens to None.
    assert_eq!(
        seal_persona_context(&kms, &row, "bank", None).unwrap(),
        None
    );
    let sealed = seal_persona_context(&kms, &row, "bank", Some("why recorded"))
        .expect("seal context")
        .expect("some cipher");
    assert!(!sealed.contains("why recorded"));
    assert_eq!(
        open_persona_context(&kms, &row, Some(&sealed))
            .unwrap()
            .as_deref(),
        Some("why recorded")
    );
    assert_eq!(open_persona_context(&kms, &row, None).unwrap(), None);
    assert_eq!(open_persona_context(&kms, &row, Some("")).unwrap(), None);
    assert_eq!(
        open_persona_context(&kms, &row, Some("not-json")).unwrap(),
        None
    );
    let err = seal_persona_context(&kms, &row, "bank", Some("")).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    let err = seal_persona_context(&kms, &row, "bank", Some(&"a".repeat(4097))).unwrap_err();
    assert_eq!(err.code, ErrorCode::OutOfRange);
    // Version and table identity: an older version's value and a stable
    // context do not open as a newer version or as a preference context.
    let next = stable_row_id("bank", "key", "2027-01-01", "row-b");
    let value = seal_persona_value(&kms, &row, "bank", "v1").expect("seal value");
    assert_eq!(
        open_persona_value(&kms, &next, &value).unwrap_err().code,
        ErrorCode::Forbidden
    );
    // Two stored rows may share one `as_of`; their ids keep the AAD apart.
    let twin = stable_row_id("bank", "key", "2026-01-01", "row-b");
    assert_ne!(row, twin);
    assert_eq!(
        open_persona_value(&kms, &twin, &value).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        open_persona_context(&kms, &preference_row_id("bank", "key"), Some(&sealed)).unwrap(),
        None
    );
}
