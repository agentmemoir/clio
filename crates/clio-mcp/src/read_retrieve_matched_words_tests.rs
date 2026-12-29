// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `matched_words` list of the MCP
//! `retrieve` payload.
//!
//! ## Owns
//! - The presence and contents of the list on every payload hit
//!
//! ## Does not own
//! - How words are matched (`clio-store`) or which hits return
//!   (`clio-retrieve`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::read_scores_test_support::{base_item, call, hits, put, state};
use serde_json::json;

#[test]
fn every_payload_hit_lists_the_query_words_in_its_text() {
    let state = state();
    put(
        &state,
        &base_item("A", "bank-a", "alpha bravo"),
        "alpha bravo",
    );

    let out = call(
        &state,
        "retrieve",
        json!({"bank": "bank-a", "query": "Bravo zulu"}),
    );

    assert_eq!(hits(&out).len(), 1, "{out}");
    assert_eq!(hits(&out)[0]["matched_words"], json!(["bravo"]), "{out}");
}
