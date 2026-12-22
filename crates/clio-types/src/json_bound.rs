// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the size bounds of JSON a caller sends: how
//! many values a text parses into, read from the bytes before any parse, and
//! how long one string in a snapshot is.
//!
//! ## Owns
//! - `json_value_bound`, the one-pass count both network listeners use
//! - `MAX_BODY_VALUES`, the value cap for a request body, a stdio frame, and
//!   imported or extracted text
//! - `snapshot_object`, the bounded parse of a text value into a snapshot
//! - `check_snapshot_strings`, the byte bound of one string in a snapshot
//!
//! ## Does not own
//! - The sync server's caps (`clio-sync`)
//! - The parse itself
//!
//! ## Boundary
//!
//! Changes to how the value count or a snapshot string is bounded should
//! normally require changes here. Changes to a listener's cap should not.
//!
//! Keep this module focused on JSON size bounds.

use crate::{AmError, ErrorCode};
use serde_json::{Map, Value};

/// The most JSON values a snapshot parsed from a text value may hold: the value
/// bound of one MCP HTTP request body, so a snapshot sent as text holds no more
/// than one sent as an object.
pub const MAX_SNAPSHOT_VALUES: usize = 64 * 1024;

/// The most UTF-8 bytes one string of a caller's snapshot may hold, a key
/// included: the bound of `source_text`, the text a snapshot value is read from.
pub const MAX_SNAPSHOT_STRING_BYTES: usize = 64 * 1024;

/// Refuse a snapshot that holds a string over [`MAX_SNAPSHOT_STRING_BYTES`] at
/// any depth. `field` names the argument in the message.
///
/// # Errors
/// `OutOfRange` for the first string or key past the bound.
pub fn check_snapshot_strings(field: &str, snapshot: &Value) -> Result<(), AmError> {
    let check = |text: &str| {
        if text.len() <= MAX_SNAPSHOT_STRING_BYTES {
            return Ok(());
        }
        Err(AmError::new(
            ErrorCode::OutOfRange,
            format!(
                "a string in {field} must be at most {MAX_SNAPSHOT_STRING_BYTES} UTF-8 bytes, \
                 got {}",
                text.len()
            ),
        ))
    };
    match snapshot {
        Value::String(text) => check(text),
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| check_snapshot_strings(field, item)),
        Value::Object(map) => map.iter().try_for_each(|(key, value)| {
            check(key)?;
            check_snapshot_strings(field, value)
        }),
        _ => Ok(()),
    }
}

/// The JSON object `text` holds, or `None` when it holds another value or no
/// JSON.
///
/// Only text that starts with `{` after JSON whitespace is parsed, and only
/// after its value count is judged, so text that cannot become a snapshot never
/// builds a value tree. Text past the bound that is not valid JSON is prose,
/// as before; that is judged by a parse that builds nothing.
///
/// # Errors
/// `InvalidArgument` when the text is a JSON value holding more than
/// [`MAX_SNAPSHOT_VALUES`] values, `OutOfRange` when the object holds a string
/// over [`MAX_SNAPSHOT_STRING_BYTES`]. `field` names the argument in the message.
pub fn snapshot_object(field: &str, text: &str) -> Result<Option<Map<String, Value>>, AmError> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\r']);
    if !text.starts_with('{') {
        return Ok(None);
    }
    if json_value_bound(text.as_bytes()) > MAX_SNAPSHOT_VALUES {
        if serde_json::from_str::<serde::de::IgnoredAny>(text).is_err() {
            return Ok(None);
        }
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "{field} holds more than {MAX_SNAPSHOT_VALUES} JSON values, the most a snapshot \
                 holds"
            ),
        ));
    }
    let Ok(value) = serde_json::from_str(text) else {
        return Ok(None);
    };
    check_snapshot_strings(field, &value)?;
    match value {
        Value::Object(map) => Ok(Some(map)),
        _ => Ok(None),
    }
}

/// Maximum JSON values one request body, stdio frame, or imported or extracted
/// text may hold, 65 536.
///
/// The text is parsed into a `serde_json::Value` tree, and every value in it
/// costs a fixed node (32 bytes, and up to a few times that inside a map) on
/// top of its text. A text of small values, such as `[0,0,0,...]`, would
/// otherwise grow to many times its 10 MiB size. With this cap the tree is at
/// most the text's string bytes plus a few MiB of nodes. A batch call holds at
/// most 50 operations, so a valid request stays far below it.
pub const MAX_BODY_VALUES: usize = 64 * 1024;

/// An upper bound on the JSON values `body` parses into, in one pass.
///
/// After the first value, every value follows a `[`, a `,` or a `:` outside a
/// string, so one plus the count of those bytes is never below the number of
/// values. Bytes inside a string, escaped quotes included, are not counted.
#[must_use]
pub fn json_value_bound(body: &[u8]) -> usize {
    let mut count = 1;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in body {
        if in_string {
            match (escaped, byte) {
                (true, _) => escaped = false,
                (false, b'\\') => escaped = true,
                (false, b'"') => in_string = false,
                _ => {}
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'[' | b',' | b':' => count += 1,
                _ => {}
            }
        }
    }
    count
}

#[cfg(test)]
#[path = "json_bound_tests.rs"]
mod json_bound_tests;
