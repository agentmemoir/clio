// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the text views of `recall` and `shared retrieve` print
//! every warning of the payload, on a page with hits and on an empty page, so a
//! degraded answer never reads as a complete one.
//!
//! ## Owns
//! - Warning assertions over synthetic payloads for both recall text views
//!
//! ## Does not own
//! - What raises a warning (see `clio-retrieve` and `clio-mcp`)
//! - The rest of the recall text layout (`cli_read_render_scores_tests`)
//!
//! ## Boundary
//!
//! Changes to how a recall view prints warnings should normally require changes
//! here. Changes to when a warning is raised should not require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::cli_read_render::render_text;
use crate::cli_style::Palette;
use crate::cli_write_group::WriteGroup;
use crate::cli_write_shared::SharedWriteGroup;
use serde_json::{Value, json};

const DEGRADED: &str = "dense leg unavailable (embed failed): embedding request failed";
const SKIPPED: &str = "skipped unreadable item `itm-2`: decrypt failed";

fn views(payload: &Value) -> [(&'static str, String); 2] {
    let palette = Palette::new(false);
    [
        ("recall", render_text("recall", payload, palette)),
        (
            "shared retrieve",
            SharedWriteGroup.render("shared retrieve", payload, palette),
        ),
    ]
}

#[test]
fn a_page_with_hits_prints_every_warning() {
    let payload = json!({
        "query": "terse",
        "hits": [{"item_id": "itm-1", "gist": "terse answers"}],
        "warnings": [DEGRADED, SKIPPED]
    });
    for (view, text) in views(&payload) {
        for warning in [DEGRADED, SKIPPED] {
            assert!(text.lines().any(|line| line == warning), "{view}: {text}");
        }
        assert!(text.contains("terse answers"), "{view}: {text}");
    }
}

#[test]
fn an_empty_page_prints_every_warning() {
    let payload = json!({"hits": [], "warnings": [DEGRADED, SKIPPED]});
    for (view, text) in views(&payload) {
        assert_eq!(text, format!("no results\n{DEGRADED}\n{SKIPPED}"), "{view}");
    }
}
