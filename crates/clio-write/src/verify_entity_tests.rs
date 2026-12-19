// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//! Entity span matcher: offsets, refusals, and linear work on long input.

use super::match_entity;
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn span_offsets_count_unicode_scalars_not_bytes() {
    assert_eq!(
        match_entity("été Ada Lovelace", &json!(" Ada ")),
        Ok((4, 7))
    );
}

#[test]
fn first_occurrence_wins() {
    assert_eq!(match_entity("Ada and Ada", &json!("Ada")), Ok((0, 3)));
}

#[test]
fn refuses_non_string_blank_and_absent_values() {
    assert!(match_entity("Ada", &json!(1)).is_err());
    assert!(match_entity("Ada", &json!("  ")).is_err());
    assert!(match_entity("Ada", &json!("Grace")).is_err());
    assert!(match_entity("A", &json!("Ada")).is_err());
}

/// A near-miss needle half the size of the source made the old per-position
/// slice compare do about n * n / 4 char compares. The search must stay linear.
#[test]
fn near_miss_needle_on_long_source_finishes_fast() {
    let source = "a".repeat(400_000);
    let needle = format!("{}b", "a".repeat(200_000));
    let started = Instant::now();
    assert!(match_entity(&source, &json!(needle)).is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "entity match took {:?}",
        started.elapsed()
    );
}
