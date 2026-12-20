// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the cursor bounds and field refusals of `tools/list`,
//! and the advertised-view bound on a client's call.
//!
//! ## Owns
//! - Behavior coverage for the cursor length bound, the cursor field
//!   refusals and `require_advertised`
//!
//! ## Does not own
//! - Paging and cursor round trips (`tools_page_tests`)
//!
//! ## Boundary
//!
//! These tests break when a cursor or view bound changes; they never change
//! it.

use super::tools_page_tests::{
    all_state, encode_raw, first_cursor, names, request, synthetic, synthetic_page, with_offset,
};
use crate::protocol::ERR_INVALID_PARAMS;
use crate::tools_page::{MAX_CURSOR_LEN, ToolScope, require_advertised};
use serde_json::json;

/// A cursor longer than any this server writes is refused before it is
/// decoded, so a request cannot make the server parse a large JSON tree out of
/// one string value; the longest real cursor stays within the bound.
#[test]
fn a_cursor_longer_than_any_written_cursor_is_refused() {
    let tools = synthetic(60);
    let longest = with_offset(&first_cursor(&tools, 10), usize::MAX);
    assert!(longest.len() <= MAX_CURSOR_LEN, "{}", longest.len());
    let forged = encode_raw(&json!(vec![0; 2000]));
    assert!(forged.len() > MAX_CURSOR_LEN);
    let error = synthetic_page(&tools, &json!({ "cursor": forged }))
        .expect_err("an oversized cursor is refused");
    assert_eq!(error.code, ERR_INVALID_PARAMS);
    assert!(error.message.contains("longer"), "{}", error.message);
}

/// Each malformed field of a well-formed tuple is refused by name.
#[test]
fn a_cursor_with_a_malformed_field_is_refused() {
    let tools = synthetic(60);
    for (fields, expected) in [
        (json!([1, 5, 10, 0]), "digest is not a string"),
        (json!([1, "digest", 0, 0]), "page size out of range"),
        (json!([1, "digest", 10, "ten"]), "non-integer field"),
    ] {
        let error = synthetic_page(&tools, &json!({ "cursor": encode_raw(&fields) }))
            .expect_err("a malformed field is refused");
        assert_eq!(error.code, ERR_INVALID_PARAMS);
        assert!(error.message.contains(expected), "{}", error.message);
    }
}

/// A client's call is bounded by the advertised view; the command line's is
/// not, and re-installing an unchanged view reports no change.
#[test]
fn only_an_advertised_call_is_bounded_by_the_view() {
    let state = all_state();
    let listed = names(&request(&state, &json!({})));
    let known = listed.first().expect("the all profile lists tools");
    assert!(require_advertised(&state, known, ToolScope::Advertised).is_ok());
    let error = require_advertised(&state, "no_such_tool", ToolScope::Advertised)
        .expect_err("an unadvertised tool is refused");
    assert!(error.message.contains("no_such_tool"), "{}", error.message);
    assert!(require_advertised(&state, "no_such_tool", ToolScope::Bound).is_ok());
    assert!(!state.replace_tool_view(), "the view did not change");
}
