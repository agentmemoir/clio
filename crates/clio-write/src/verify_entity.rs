// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//
//! # Responsibility
//!
//! This module is responsible for entity/string span matching under NFC + trim.
//!
//! ## Owns
//! - Contiguous substring match for extractive identity strings
//!
//! ## Does not own
//! - Number/date parse rules
//!
//! ## Boundary
//!
//! Changes to entity match / trim rules should normally require changes here.

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

/// Locate `value` as a contiguous NFC substring of `source` (already NFC).
///
/// Returns Unicode scalar `[start, end)` into `source`.
///
/// # Errors
/// Empty required string, or no exact contiguous match (paraphrase / fuzzy).
pub fn match_entity(source: &str, value: &Value) -> Result<(usize, usize), String> {
    let raw = value
        .as_str()
        .ok_or_else(|| "entity field must be a string".to_owned())?;
    let needle: String = raw.nfc().collect::<String>();
    let needle = needle.trim();
    if needle.is_empty() {
        return Err("empty entity value".into());
    }
    // `str::find` is linear in the source length. A valid UTF-8 needle can only
    // match at a char boundary, so the byte offset maps to a scalar offset.
    let byte = source
        .find(needle)
        .ok_or_else(|| "entity not found as contiguous source span".to_owned())?;
    let start = source[..byte].chars().count();
    Ok((start, start + needle.chars().count()))
}

#[cfg(test)]
#[path = "verify_entity_tests.rs"]
mod verify_entity_tests;
