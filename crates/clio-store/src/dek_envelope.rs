// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the versioned ciphertext envelope a DEK
//! provider returns and the stores keep as JSON text.
//!
//! ## Owns
//! - `CiphertextEnvelope` and its storage text form
//! - `envelope_aad`, the associated data an envelope is bound to
//!
//! ## Does not own
//! - Sealing and opening (the `DekProvider` in `dek`)
//!
//! ## Boundary
//!
//! Changes to the envelope shape should normally require changes here.
//! Changes to key custody or crypto should not.
//!
//! Keep this module focused on the envelope shape.

use clio_types::{AmError, ErrorCode};
use serde::{Deserialize, Serialize};

/// Domain label at the head of every envelope AAD.
pub(crate) const AAD_LABEL: &[u8] = b"clio-dek-envelope-v1";
/// Envelope AAD format version, one byte after the label.
pub(crate) const AAD_VERSION: u8 = 1;

/// Build the associated data that binds one envelope to its field, row, and
/// subject.
///
/// The encoding is the label, one version byte, the field role, the row id,
/// and the subject id, each encoded into a length-prefixed field with a
/// big-endian `u32`, then the key version as four bytes. Length prefixes keep
/// two adjacent values from running into each other, so no pair of different
/// `(field, row_id, subject_id)` inputs can produce the same bytes.
pub(crate) fn envelope_aad(
    field: &str,
    row_id: &str,
    subject_id: &str,
    key_version: u32,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64);
    aad.extend_from_slice(AAD_LABEL);
    aad.push(AAD_VERSION);
    for value in [field, row_id, subject_id] {
        aad.extend_from_slice(&(value.len() as u32).to_be_bytes());
        aad.extend_from_slice(value.as_bytes());
    }
    aad.extend_from_slice(&key_version.to_be_bytes());
    aad
}

/// Versioned ciphertext envelope stored in `items.content_ciphertext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiphertextEnvelope {
    /// Data-subject id this ciphertext was sealed under.
    pub subject_id: String,
    /// DEK version used at seal time.
    pub key_version: u32,
    /// Base64 24-byte nonce.
    pub nonce_b64: String,
    /// Base64 ciphertext (includes Poly1305 tag).
    pub ciphertext_b64: String,
}

impl CiphertextEnvelope {
    /// Encode envelope as JSON text for the content column.
    ///
    /// # Errors
    /// Serialization failure (should not happen for this shape).
    pub fn to_storage_string(&self) -> String {
        serde_json::to_string(self).expect("CiphertextEnvelope always serializes")
    }

    /// Decode envelope JSON from the content column.
    ///
    /// # Errors
    /// Malformed envelope JSON. Reported as
    /// [`clio_types::ErrorCode::UnreadableContent`]: the row's own content is
    /// unreadable, which is not a backend failure.
    pub fn from_storage_string(raw: &str) -> Result<Self, AmError> {
        serde_json::from_str(raw).map_err(|e| {
            AmError::new(
                ErrorCode::UnreadableContent,
                format!("ciphertext envelope decode failed: {e}"),
            )
        })
    }
}

#[cfg(test)]
#[path = "dek_envelope_tests.rs"]
mod dek_envelope_tests;
