// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for turning one push body into its bank and its
//! mutations under the push route's parse bounds.
//!
//! ## Owns
//! - The value bound a push body is judged by before it is parsed
//! - The mutation bound a parsed push is judged by before any row decodes
//! - The byte bound each decoded mutation is judged by before it is stored
//! - The same value bound on each sealed row this peer opens, judged on the
//!   opened bytes before any reader parses them
//! - `decode_push` and its argument refusals
//!
//! ## Does not own
//! - The byte cap on the body and the read itself (`http`, `server_conn`)
//! - Authorization, apply, and the acknowledgement (`server_push`)
//! - The value count itself (`clio_types::json_value_bound`)
//!
//! ## Boundary
//!
//! Changes to how a push body is decoded or bounded should normally require
//! changes here. Changes to what the route does with the mutations should not
//! require changes here.
//!
//! Keep this module focused on push body decoding.

use crate::client_feed::PUSH_KINDS;
use crate::crypto::SyncCipherKey;
use crate::protocol::{SyncContent, SyncMutation};
use clio_types::{AmError, ErrorCode, json_value_bound};
use serde_json::Value;

/// Most mutations one push may carry: one feed page of every kind a client
/// pushes, which is the largest batch `push_bank` sends.
pub(crate) const MAX_PUSH_MUTATIONS: usize = PUSH_KINDS.len() * crate::PULL_PAGE_LIMIT;

/// JSON values one mutation may hold on average, envelope and content together.
///
/// A sealed row holds about twenty and a plaintext item row about sixty, so a
/// full batch of either stays well below the cap.
const VALUES_PER_MUTATION: usize = 128;

/// Most JSON values one push body may hold: the largest batch plus one
/// mutation's share for the envelope.
///
/// The body is parsed into a `serde_json::Value` tree, and every value costs a
/// fixed node (32 bytes, and up to a few times that inside a map) on top of its
/// text. A 16 MiB body of small values, such as `[0,0,0,...]`, would otherwise
/// grow to many times its size on every connection the pool serves. With this
/// cap the nodes take a few MiB beyond the body's string bytes.
pub(crate) const MAX_PUSH_VALUES: usize = (MAX_PUSH_MUTATIONS + 1) * VALUES_PER_MUTATION;

/// Most serialized bytes one pushed mutation may hold: one pull page's byte
/// budget. A stored row is then never larger than the page that serves it, so
/// a pull read bounded by that budget holds at most one more row of this size.
pub(crate) const MAX_PUSH_ROW_BYTES: usize = crate::PULL_RESPONSE_BYTE_BUDGET;

/// The bank and the mutations one push body carries.
///
/// The value bound is judged on the bytes before the parse, so a body of many
/// small values never builds its tree. Each mutation is moved out of the tree
/// as it decodes, so the body is never held twice.
///
/// A sealed row is one string on the wire, but a peer that holds `sync_key`
/// opens it and parses the payload for the subject guard and the apply path.
/// Each payload this key opens is judged by the same value bound before any
/// of those parses, so the push is refused whole rather than a row being read
/// as one this peer cannot open.
///
/// # Errors
/// [`ErrorCode::OutOfRange`] for a body past the value bound, a push past the
/// mutation bound, a mutation past the byte bound, or a sealed payload past the
/// value bound.
/// [`ErrorCode::InvalidArgument`] for a body that is not JSON, or a mutation
/// that does not decode as one.
pub(crate) fn decode_push(
    body: &str,
    sync_key: Option<&SyncCipherKey>,
) -> Result<(String, Vec<SyncMutation>), AmError> {
    if json_value_bound(body.as_bytes()) > MAX_PUSH_VALUES {
        return Err(AmError::new(
            ErrorCode::OutOfRange,
            format!("push body holds more than {MAX_PUSH_VALUES} JSON values"),
        ));
    }
    let mut payload: Value = serde_json::from_str(body)
        .map_err(|e| AmError::new(ErrorCode::InvalidArgument, format!("bad push body: {e}")))?;
    let bank = payload
        .get("bank")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(Value::Array(rows)) = payload.get_mut("mutations").map(Value::take) else {
        return Ok((bank, Vec::new()));
    };
    if rows.len() > MAX_PUSH_MUTATIONS {
        return Err(AmError::new(
            ErrorCode::OutOfRange,
            format!("push carries more than {MAX_PUSH_MUTATIONS} mutations"),
        ));
    }
    let mutations = rows
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<SyncMutation>, _>>()
        .map_err(|e| AmError::new(ErrorCode::InvalidArgument, format!("bad mutation: {e}")))?;
    if mutations
        .iter()
        .any(|m| serialized_len(m) > MAX_PUSH_ROW_BYTES)
    {
        return Err(AmError::new(
            ErrorCode::OutOfRange,
            format!("push mutation holds more than {MAX_PUSH_ROW_BYTES} bytes"),
        ));
    }
    if let Some(key) = sync_key {
        mutations
            .iter()
            .try_for_each(|m| check_sealed_values(key, m))?;
    }
    Ok((bank, mutations))
}

/// The bytes one mutation serializes to, counted without a buffer. A
/// client-encrypted journal row stores exactly these bytes.
fn serialized_len(m: &SyncMutation) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, m).map_or(usize::MAX, |()| count.0)
}

/// Refuse a sealed row whose payload, once `key` opens it, holds more than
/// [`MAX_PUSH_VALUES`] JSON values. A row this key does not open is left to
/// the readers, which treat it as before.
fn check_sealed_values(key: &SyncCipherKey, m: &SyncMutation) -> Result<(), AmError> {
    let SyncContent::Cipher(cipher) = &m.content else {
        return Ok(());
    };
    match key.open(cipher, &m.execution_view().aad()) {
        Ok(bytes) if json_value_bound(&bytes) > MAX_PUSH_VALUES => Err(AmError::new(
            ErrorCode::OutOfRange,
            format!("sealed payload holds more than {MAX_PUSH_VALUES} JSON values"),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "server_push_decode_tests.rs"]
mod server_push_decode_tests;
