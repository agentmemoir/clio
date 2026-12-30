// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for dropping the live clock values from a tool
//! outcome, so two calls that run in different seconds still compare.
//!
//! ## Owns
//! - Masking measured latency and the stamps the server takes from its clock
//!
//! ## Does not own
//! - Which outcomes are compared (see the parent, `confirmation_tests`)
//! - Masking the identity a fresh store mints for itself (the parent)
//!
//! ## Boundary
//!
//! A new server stamp in a tool's answer is masked here, and only when it has
//! the server's form.

use serde_json::{Value, json};

use super::PINNED;

/// One outcome with the live clock values dropped: two calls never agree on
/// measured latency, and a server-stamped `timestamp`, `opened_at` or
/// `finished_at` is the second they ran in. A caller-supplied timestamp
/// survives, so an echo is still compared, and a stamp that one route leaves
/// out or does not write as a UTC second still differs.
pub(super) fn without_live_clock(mut value: Value) -> Value {
    if let Some(payload) = value.get_mut("payload").and_then(Value::as_object_mut) {
        payload.remove("metrics");
        if payload
            .get("timestamp")
            .is_some_and(|stamp| stamp.as_str() != Some(PINNED))
        {
            payload.insert("timestamp".to_owned(), json!("<clock>"));
        }
        for key in ["opened_at", "finished_at"] {
            if let Some(stamp) = payload.get_mut(key).filter(|stamp| is_utc_second(stamp)) {
                *stamp = json!("<clock>");
            }
        }
    }
    value
}

/// Whether `stamp` is a string of the form `2024-01-01T00:00:00Z`.
fn is_utc_second(stamp: &Value) -> bool {
    const SHAPE: &str = "0000-00-00T00:00:00Z";
    stamp.as_str().is_some_and(|text| {
        text.len() == SHAPE.len()
            && text.chars().zip(SHAPE.chars()).all(|(ch, want)| {
                if want == '0' {
                    ch.is_ascii_digit()
                } else {
                    ch == want
                }
            })
    })
}

#[test]
fn issue_1458_the_clock_mask_hides_the_stamped_second_and_nothing_else() {
    let answer = |opened_at: &str, state: &str| {
        without_live_clock(json!({
            "payload": { "opened_at": opened_at, "finished_at": opened_at, "state": state },
        }))
    };
    let first = answer("2026-01-01T00:00:00Z", "received");
    assert_eq!(first, answer("2026-01-01T00:00:01Z", "received"));
    assert_ne!(first, answer("2026-01-01T00:00:00Z", "complete"));
    assert_ne!(first, answer("", "received"));
}
