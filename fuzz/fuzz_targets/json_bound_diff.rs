// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This fuzz target checks that the JSON value bound never undercounts the values a parser produces.
//!
//! ## Owns
//! - Counting the values of each parsed JSON document.
//! - Comparing that count with the bound on raw bytes and on the lossy UTF-8 copy.
//!
//! ## Does not own
//! - The bound itself (clio-types).
//! - Corpus storage and crash triage (cargo-fuzz).
//!
//! ## Boundary
//!
//! Changes to the bound's counting rules should normally require changes here.
//! Changes to unrelated JSON handling should not require changes here.
//!
//! Keep this module focused on one differential check.

#![no_main]
use libfuzzer_sys::fuzz_target;
use serde_json::Value;
fn count(v: &Value) -> usize {
    1 + match v {
        Value::Array(a) => a.iter().map(count).sum(),
        Value::Object(o) => o.values().map(count).sum(),
        _ => 0,
    }
}
// Differential: json_value_bound must never be below the parsed value count,
// on the raw bytes and after the lossy UTF-8 copy the HTTP and sync readers make.
fuzz_target!(|data: &[u8]| {
    let bound = clio_types::json_value_bound(data);
    let text = String::from_utf8_lossy(data);
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        let n = count(&v);
        assert!(n <= bound, "bound {bound} < values {n}");
    }
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        assert!(count(&v) <= clio_types::json_value_bound(text.trim().as_bytes()));
    }
});
