// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the ciphertext envelope's
//! storage text: it reads back what it wrote, starts with its slot name, and
//! a malformed text is unreadable content, not a backend failure.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::dek_envelope::CiphertextEnvelope;
use clio_types::ErrorCode;

#[test]
fn the_storage_text_reads_back_and_starts_with_the_slot() {
    let envelope = CiphertextEnvelope {
        subject_id: "alice".into(),
        key_version: 2,
        nonce_b64: "bm9uY2U=".into(),
        ciphertext_b64: "Y2lwaGVy".into(),
    };
    let text = envelope.to_storage_string();
    assert!(text.starts_with(r#"{"subject_id":"alice","#), "{text}");
    assert_eq!(
        CiphertextEnvelope::from_storage_string(&text).unwrap(),
        envelope
    );
}

#[test]
fn a_malformed_text_is_unreadable_content() {
    let err = CiphertextEnvelope::from_storage_string("not json").unwrap_err();
    assert_eq!(err.code, ErrorCode::UnreadableContent);
}
