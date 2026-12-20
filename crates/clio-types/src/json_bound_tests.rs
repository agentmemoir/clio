// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the JSON value bound: it never counts a byte inside a
//! string and never falls below the real value count.
//!
//! ## Owns
//! - Behavior coverage for `json_value_bound`
//!
//! ## Does not own
//! - The listener caps that read the bound (`clio-mcp`, `clio-sync`)
//!
//! ## Boundary
//!
//! These tests break when the bound's count changes; they never change it.
//!
//! Keep this module focused on the value bound.

use super::json_value_bound;

#[test]
fn the_value_bound_never_counts_bytes_inside_a_string() {
    // One string value whose text holds every counted byte and an escaped quote.
    assert_eq!(json_value_bound(br#""[,:\"[,:""#), 1);
    // Four values (the object, `1`, the array, `2`); the comma before the
    // second key adds one more, so the bound is five.
    assert_eq!(json_value_bound(br#"{"a":1,"b":[2]}"#), 5);
    assert!(json_value_bound(b"[1,2,3]") >= 4);
}

#[test]
fn an_escaped_backslash_ends_the_escape_before_the_closing_quote() {
    // `"\\"` is one string holding one backslash; the comma after it is outside.
    assert_eq!(json_value_bound(br#"["\\",1]"#), 3);
}
