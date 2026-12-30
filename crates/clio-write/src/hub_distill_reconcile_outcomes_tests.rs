// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the outcomes after which a unit is never
//! rebuilt: the wave reports them, and the unit's text is withheld.
//!
//! ## Owns
//! - The hub-gone and no-source outcomes paired with the read decision
//!
//! ## Does not own
//! - The read decision itself (`clio-store`) or the read surfaces
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill::hub_distill_reconcile_tests::{
    BANK, HUB, UNIT, discard_item, first_wave, seeded, wave,
};
use clio_store::{CorrectionSpec, SqliteStore, Store, unit_withheld};

fn withheld(store: &SqliteStore) -> bool {
    let item = store.get_memory_item(BANK, UNIT).unwrap().unwrap();
    unit_withheld(store, BANK, &item).unwrap()
}

#[test]
fn a_unit_reported_hub_gone_is_withheld() {
    let (store, mut engine) = seeded();
    first_wave(&mut engine);
    assert!(!withheld(&store), "a current unit reads as before");

    discard_item(&store, HUB);

    assert_eq!(wave(&engine).reconcile_stale_kept, vec![HUB.to_owned()]);
    assert!(withheld(&store));
}

#[test]
fn a_unit_reported_without_sources_is_withheld() {
    let (store, mut engine) = seeded();
    first_wave(&mut engine);
    for source in ["n1", "n2", "n3"] {
        discard_item(&store, source);
    }

    assert_eq!(wave(&engine).reconcile_stale_kept, vec![HUB.to_owned()]);
    assert!(withheld(&store));
}

/// An operator correction closes the unit's revision: the wave leaves it alone,
/// and the closed row answers from the record.
#[test]
fn a_superseded_revision_of_a_current_unit_reads_as_before() {
    let (store, mut engine) = seeded();
    first_wave(&mut engine);
    // The replacement carries no source ref, as `correct` builds it.
    let ts = "2026-06-05T00:00:00Z";
    let mut corrected = store.get_memory_item(BANK, UNIT).unwrap().unwrap();
    corrected.id = "corrected".into();
    corrected.source_ref = None;
    corrected.valid_from = ts.into();
    corrected.tx_from = ts.into();
    store
        .correct_item(&CorrectionSpec {
            bank_id: BANK.into(),
            prior_item_id: UNIT.into(),
            new_item: corrected,
            reason: "misstated".into(),
            actor: "operator".into(),
            timestamp: ts.into(),
        })
        .unwrap();

    assert_eq!(wave(&engine).reconcile_stale_kept, vec![HUB.to_owned()]);
    assert!(!withheld(&store), "the unit lost no source");
}
