// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the mission summary the profile-get surfaces show.
//!
//! ## Owns
//! - Assertions over `RetentionMissionSummary::from_profile`
//!
//! ## Does not own
//! - The mission schema and validation (see `crate::retention_mission`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::RetentionMissionSummary;
use crate::retention::{RETENTION_PROFILE_VERSION, RetentionProfile};

#[test]
fn a_mission_is_summarized_as_counts_and_both_version_keys() {
    assert!(RetentionMissionSummary::from_profile(&RetentionProfile::default()).is_none());

    let profile: RetentionProfile = serde_json::from_str(
        r#"{"mission": {"mission_statement": "keep decisions",
            "keep_examples": [{"text": "decision"}, {"text": "ruling"}],
            "drop_examples": [{"text": "heartbeat"}]}}"#,
    )
    .expect("profile");
    let summary = RetentionMissionSummary::from_profile(&profile).expect("mission");
    assert_eq!(
        serde_json::to_value(summary).expect("serialize"),
        serde_json::json!({
            "statement": "keep decisions",
            "keep_examples": 2,
            "drop_examples": 1,
            "version": RETENTION_PROFILE_VERSION,
            "schema_version": RETENTION_PROFILE_VERSION,
        })
    );
}
