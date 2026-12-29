// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how `inspect` arguments become the
//! store filter.
//!
//! ## Owns
//! - Accepted keys, refused values, and page bounds
//!
//! ## Does not own
//! - What the store then selects (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::parse;
use clio_store::InspectValidity;
use clio_types::{EpisodicType, ErrorCode};
use serde_json::json;

#[test]
fn every_filter_key_reaches_the_store_filter() {
    let filter = parse(
        "bank-a",
        &json!({"limit": 500, "offset": 3, "filter": {
            "category": "persona",
            "episodic_type": "failure",
            "epistemic_kind": "belief",
            "subject_id": "subject-1",
            "validity": "active",
            "time_start": "2026-01-01",
            "time_end": "2026-01-02",
            "include_discarded": true,
        }}),
    )
    .expect("filter");
    assert_eq!(filter.bank_id, "bank-a");
    assert_eq!(filter.category.as_deref(), Some("persona"));
    assert_eq!(filter.episodic_type, Some(EpisodicType::Failure));
    assert_eq!(filter.epistemic_kind.as_deref(), Some("belief"));
    assert_eq!(filter.subject_id.as_deref(), Some("subject-1"));
    assert_eq!(filter.validity, InspectValidity::Active);
    assert_eq!(filter.time_start.as_deref(), Some("2026-01-01"));
    assert_eq!(filter.time_end.as_deref(), Some("2026-01-02"));
    assert!(filter.include_discarded);
    assert_eq!((filter.limit, filter.offset), (200, 3));

    let bare = parse("bank-a", &json!({})).expect("filter");
    assert_eq!((bare.limit, bare.offset), (50, 0));
    assert_eq!((bare.episodic_type, bare.subject_id), (None, None));
}

#[test]
fn a_selector_that_cannot_be_read_is_refused() {
    for (filter, code) in [
        (
            json!({"episodic_type": "tasks"}),
            ErrorCode::InvalidArgument,
        ),
        (json!({"episodic_type": 1}), ErrorCode::InvalidType),
        (json!({"subject_id": ""}), ErrorCode::InvalidArgument),
        (json!({"subject_id": ["s"]}), ErrorCode::InvalidType),
        (json!({"include_discarded": "yes"}), ErrorCode::InvalidType),
        (json!({"subject": "s"}), ErrorCode::InvalidArgument),
        (json!("task"), ErrorCode::InvalidType),
    ] {
        let refused = parse("bank-a", &json!({"filter": filter})).expect_err("refused");
        assert_eq!(refused.code, code, "{filter}: {refused}");
    }
}
