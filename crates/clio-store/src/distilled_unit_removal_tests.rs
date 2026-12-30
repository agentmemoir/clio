// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the record's removal and refusal transitions.
//!
//! ## Owns
//! - Transition scenarios
//!
//! ## Does not own
//! - Which revisions are withheld (`distilled_withdrawn_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::distilled_revision::snapshot_projection;
use crate::distilled_unit::{DistilledUnitRecord, STALE_REVISION_REJECTED, STALE_SOURCE_REMOVED};

fn record() -> DistilledUnitRecord {
    DistilledUnitRecord::new(
        "bank",
        "unit",
        "hub",
        vec!["n1".into(), "n2".into()],
        "hub_distilled",
        "2026-06-01T00:00:00Z",
    )
}

#[test]
fn a_second_removal_keeps_a_recorded_refusal() {
    let mut record = record();
    record.mark_source_removed("t1");
    assert!(!record.rebuild_refused(), "the wave is still to come");

    record.mark_rebuild_refused(None, "t2");
    record.mark_source_removed("t3");

    assert_eq!(record.stale_reason.as_deref(), Some(STALE_SOURCE_REMOVED));
    assert_eq!(
        record.stale_detail.as_deref(),
        Some(STALE_REVISION_REJECTED)
    );
    assert_eq!(snapshot_projection(&record)["rebuild_refused"], true);
}

#[test]
fn a_removal_after_a_plain_refusal_keeps_it() {
    let mut record = record();
    record.mark_rebuild_refused(Some("below_threshold".into()), "t1");
    assert_eq!(
        record.stale_reason.as_deref(),
        Some(STALE_REVISION_REJECTED)
    );
    assert!(
        snapshot_projection(&record)
            .get("rebuild_refused")
            .is_none()
    );

    record.mark_source_removed("t2");

    assert_eq!(record.stale_reason.as_deref(), Some(STALE_SOURCE_REMOVED));
    assert_eq!(record.stale_detail.as_deref(), Some("below_threshold"));
    assert_eq!(snapshot_projection(&record)["rebuild_refused"], true);
}
