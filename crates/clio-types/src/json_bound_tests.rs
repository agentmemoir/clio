// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the JSON value bound: it never counts a byte inside a
//! string and never falls below the real value count.
//!
//! ## Owns
//! - Behavior coverage for `json_value_bound`, `snapshot_object` and
//!   `check_snapshot_strings`
//!
//! ## Does not own
//! - The listener caps that read the bound (`clio-mcp`, `clio-sync`)
//!
//! ## Boundary
//!
//! These tests break when the bound's count changes; they never change it.
//!
//! Keep this module focused on the value bound.

use super::{
    MAX_SNAPSHOT_STRING_BYTES, MAX_SNAPSHOT_VALUES, check_snapshot_strings, json_value_bound,
    snapshot_object,
};
use serde_json::json;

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

#[test]
fn snapshot_object_parses_only_an_object_within_the_bound() {
    let object = snapshot_object("new_value", r#" {"entity":"new"}"#).expect("within");
    assert_eq!(object.map(|map| map.len()), Some(1));
    assert_eq!(
        snapshot_object("new_value", "[0,0,0]").expect("array"),
        None
    );
    assert_eq!(
        snapshot_object("new_value", "plain prose").expect("prose"),
        None
    );
    assert_eq!(
        snapshot_object("new_value", "{ not json").expect("broken"),
        None
    );
    // Only JSON whitespace may lead the object, as for the parse itself.
    assert_eq!(
        snapshot_object("new_value", "\u{a0}{\"a\":1}").expect("nbsp"),
        None
    );
}

#[test]
fn snapshot_object_reads_prose_past_the_bound_as_prose() {
    let commas = ",".repeat(MAX_SNAPSHOT_VALUES + 1);
    assert_eq!(
        snapshot_object("new_value", &format!("{{ log {commas}")).expect("prose"),
        None
    );
}

#[test]
fn snapshot_object_refuses_an_object_past_the_bound() {
    let zeros = vec!["0"; MAX_SNAPSHOT_VALUES].join(",");
    let err =
        snapshot_object("new_value", &format!(r#"{{"v":[{zeros}]}}"#)).expect_err("past the bound");
    assert_eq!(err.code, crate::ErrorCode::InvalidArgument);
    assert!(err.message.contains("new_value"), "{}", err.message);
    // An array past the bound cannot become a snapshot, so it is never judged.
    assert_eq!(
        snapshot_object("new_value", &format!("[{zeros}]")).expect("array"),
        None
    );
}

#[test]
fn a_snapshot_string_is_bounded_in_utf8_bytes_at_any_depth() {
    // Two bytes each, so the bound is on bytes and not on characters.
    let at_cap = "é".repeat(MAX_SNAPSHOT_STRING_BYTES / 2);
    let over = format!("{at_cap}x");
    check_snapshot_strings("snapshot", &json!({"a": at_cap, "b": [at_cap, 1, null]}))
        .expect("at the bound");
    for snapshot in [
        json!({ "a": over }),
        json!({"a": [1, {"b": over}]}),
        json!({"a": {over.clone(): 1}}),
        json!(over),
    ] {
        let err = check_snapshot_strings("snapshot", &snapshot).expect_err("past the bound");
        assert_eq!(err.code, crate::ErrorCode::OutOfRange);
        assert!(
            err.message
                .contains("a string in snapshot must be at most 65536 UTF-8 bytes, got 65537"),
            "{}",
            err.message
        );
    }
}

#[test]
fn snapshot_object_refuses_a_string_past_the_byte_bound() {
    let at_cap = "x".repeat(MAX_SNAPSHOT_STRING_BYTES);
    let object = snapshot_object("new_value", &format!(r#"{{"v":"{at_cap}"}}"#)).expect("at cap");
    assert_eq!(object.map(|map| map.len()), Some(1));
    let err = snapshot_object("new_value", &format!(r#"{{"v":"{at_cap}x"}}"#))
        .expect_err("past the bound");
    assert_eq!(err.code, crate::ErrorCode::OutOfRange);
    assert!(err.message.contains("new_value"), "{}", err.message);
}
