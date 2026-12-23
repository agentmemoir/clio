// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the push-watermark token: the opaque text a
//! client's per-kind push cursor is stored as.
//!
//! ## Owns
//! - Encoding and decoding the token (body + checksum)
//! - The same token without the entity id its body names
//!
//! ## Does not own
//! - The body's `(stamp, entity_id)` split (`sync_store_rows`)
//! - Which cursor labels hold one, and when a cursor advances (`clio-sync`)
//! - The server's own `push` and `pull` cursors (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to the token text should normally require changes here. Changes to
//! the change feeds should not.

use crate::erase_hash::sha256_hex;
use crate::sync_store_rows::{WM_ENTITY_SEP, split_push_watermark};
use base64::Engine;
use clio_types::{AmError, ErrorCode};

/// Opaque watermark token codec for the client-side push change feed.
/// The watermark is a local timestamp, not a peer-issued cursor; clients own it.
pub fn encode_watermark(bank: &str, stamp: &str) -> String {
    let text = format!("wm:{stamp}:{}", checksum_str(bank, stamp));
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes())
}

/// Decode an opaque watermark token into its timestamp.
///
/// # Errors
/// Malformed token or checksum mismatch.
pub fn decode_watermark(bank: &str, token: &str) -> Result<String, AmError> {
    if token.is_empty() {
        return Ok("1970-01-01T00:00:00Z".to_owned());
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let text = String::from_utf8(raw)
        .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let body = text
        .strip_prefix("wm:")
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    let (stamp, sum) = body
        .rsplit_once(':')
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "malformed watermark"))?;
    if !checksum_str_check(bank, stamp, sum) {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "watermark checksum mismatch",
        ));
    }
    Ok(stamp.to_owned())
}

fn checksum_str(bank: &str, stamp: &str) -> String {
    let digest = sha256_hex("am-sync-wm".as_bytes(), &format!("{bank}|{stamp}"));
    digest[..12].to_owned()
}

fn checksum_str_check(bank: &str, stamp: &str, sum: &str) -> bool {
    !stamp.is_empty() && checksum_str(bank, stamp) == sum
}

/// `token` with the stamp alone, or `None` when it names no entity or is not
/// a push watermark of `bank`.
///
/// The feed then selects every row of that stamp again, so no row is skipped,
/// and the peer already holds the ones it acknowledged.
pub(crate) fn without_entity(bank: &str, token: &str) -> Option<String> {
    let body = decode_watermark(bank, token).ok()?;
    let (stamp, entity) = split_push_watermark(&body);
    (!entity.is_empty()).then(|| encode_watermark(bank, &format!("{stamp}{WM_ENTITY_SEP}")))
}

#[cfg(test)]
#[path = "push_watermark_tests.rs"]
mod push_watermark_tests;
