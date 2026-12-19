// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that stderr telemetry lines carry no
//! memory content.
//!
//! ## Owns
//! - Preview-free line tests for admission and verify events
//!
//! ## Does not own
//! - Preview construction and masking (see `clio-admission`, `clio-write`)
//! - Signal sources (see `runtime_sinks_tests`)
//!
//! ## Boundary
//!
//! Changes to what a stderr telemetry line may contain should normally require changes here.
//! Changes to event shapes should not require changes here.
//!
//! Keep this module focused on content-free stderr lines.

use super::*;
use serde_json::json;

const CONTENT: &str = "SECRET_MARKER_XYZ the launch code is hunter2";

#[test]
fn an_admission_line_keeps_the_decision_and_drops_the_content_preview() {
    let event = AdmissionEvent {
        operation: "admit_accept".into(),
        candidate_key: "task_spec".into(),
        candidate_kind: "semantic".into(),
        admission_score: Some(0.7),
        rejection_reason: None,
        bank: "bank-a".into(),
        actor: "agent-1".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
        preview: json!({"gist": CONTENT, "snapshot": {"entity": "api_key: sk-live-SECRET"}}),
    };
    let line = event_line("admission", &event);
    assert!(line.starts_with("admission {"), "{line}");
    assert!(
        line.contains("admit_accept") && line.contains("bank-a"),
        "{line}"
    );
    for leaked in ["SECRET_MARKER_XYZ", "hunter2", "sk-live-SECRET", "preview"] {
        assert!(!line.contains(leaked), "{leaked} reached stderr: {line}");
    }
}

#[test]
fn a_verify_line_drops_the_content_preview() {
    let event = VerifyEvent {
        operation: "verify_fail".into(),
        bank: "bank-a".into(),
        actor: "agent-1".into(),
        principal: None,
        source_ref: "src-1".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
        failure_fields: vec!["entity".into()],
        preview: json!({"gist": CONTENT}),
    };
    let line = event_line("verify", &event);
    assert!(
        line.contains("verify_fail") && line.contains("entity"),
        "{line}"
    );
    assert!(!line.contains("hunter2"), "content reached stderr: {line}");
}
