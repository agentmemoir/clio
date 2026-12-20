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
//!
//! ## Does not own
//! - Sealing and opening (the `DekProvider` in `dek`)
//! - The associated data an envelope is bound to (`dek`)
//!
//! ## Boundary
//!
//! Changes to the envelope shape should normally require changes here.
//! Changes to key custody or crypto should not.
//!
//! Keep this module focused on the envelope shape.

use clio_types::{AmError, ErrorCode};
use serde::{Deserialize, Serialize};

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
