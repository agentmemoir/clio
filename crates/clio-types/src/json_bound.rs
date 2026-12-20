// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for an upper bound on the JSON values a request
//! body parses into, read from the bytes before any parse.
//!
//! ## Owns
//! - `json_value_bound`, the one-pass count both network listeners use
//!
//! ## Does not own
//! - The caps each listener applies (`clio-mcp` HTTP and the sync server)
//! - The parse itself
//!
//! ## Boundary
//!
//! Changes to how the value count is bounded should normally require changes
//! here. Changes to a listener's cap should not require changes here.
//!
//! Keep this module focused on the value bound.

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
