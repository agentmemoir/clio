// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what reads still return of a distilled unit
//! after a removal that Clio 0.3.2 recorded.
//!
//! ## Owns
//! - The scenario of a revision closed before such a removal
//!
//! ## Does not own
//! - The wave harness and the other scenarios (`hub_distill_withheld_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{ADMIT, HUB, REFUSE, UNIT, UNIT_OF_UNIT, Waves, on_postgres, on_sqlite};
use clio_store::STALE_REVISION_REJECTED;

/// The first revision is refused with no removal and replaced before the source
/// it never quoted is discarded.
fn a_revision_closed_before_the_removal_reads(waves: &Waves) {
    for source in ["k1", "k2", "k3"] {
        waves.add(UNIT, source);
    }
    waves.wave(ADMIT);
    waves.add(HUB, "n4");
    waves.wave(REFUSE);
    assert_eq!(
        waves.record(UNIT).stale_reason.as_deref(),
        Some(STALE_REVISION_REJECTED)
    );
    waves.add(HUB, "n5");
    waves.wave(ADMIT);
    waves.add(HUB, "n6");
    waves.wave(ADMIT);
    let mut record = waves.record(UNIT);
    assert_eq!(record.revision, 3);
    record.source_ids.retain(|id| id != "n6");
    waves.0.update_distilled_unit(&record, "agent").unwrap();
    waves.discard("n6");
    waves.unnumbered_row("n6");

    assert!(!waves.withheld(UNIT), "the first revision never quoted n6");
    let current = waves.record(UNIT_OF_UNIT).current_revision_item_id();
    assert!(!waves.withheld(&current), "its hub is that revision");
}

#[test]
fn sqlite_closed_before() {
    on_sqlite(a_revision_closed_before_the_removal_reads);
}

#[test]
fn postgres_closed_before() {
    on_postgres(a_revision_closed_before_the_removal_reads);
}
