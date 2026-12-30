// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what a wave reads of the units that quote other units: how
//! often it reads them, and when it reads them again.
//!
//! ## Owns
//! - The item reads of a wave over a bank with no discard
//! - What a memo of those reads answers after another writer's discard
//!
//! ## Does not own
//! - What a wave does with a unit that lost a source (`hub_distill_withheld_tests`)
//!
//! ## Boundary
//!
//! Changes to what a wave reads or keeps of what it reads should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill::hub_distill_crash_tests::engine_over;
use crate::hub_distill::hub_distill_tests::{ctx, semantic, store};
use crate::hub_distill_model::HUB_DISTILL_MARKER;
use crate::hub_distill_test_support::CrashSeam;
use clio_config::retention::ResolvedRetention;
use clio_store::{DistilledUnitRecord, DistilledUnitStore, SourceUse, SqliteStore, Store, Walks};
use std::sync::Arc;

const BANK: &str = "bank";

// The numbers are padded, so a wave meets the units in chain order.
fn unit_id(n: usize) -> String {
    format!("hub-distill:{BANK}:h{n:02}")
}

/// `units` units in a row: each quotes a hub and a source of its own, and the
/// unit before it.
fn chain(units: usize) -> Arc<SqliteStore> {
    let store = store();
    for n in 0..units {
        let mut sources = vec![format!("s{n}")];
        sources.extend(n.checked_sub(1).map(unit_id));
        for id in [format!("h{n:02}"), format!("s{n}")] {
            let item = semantic(&id, BANK, &format!("note {id}"));
            store.create_memory_item(&item, "agent").unwrap();
        }
        let mut item = semantic(&unit_id(n), BANK, "summary");
        item.source_ref = Some(HUB_DISTILL_MARKER.into());
        let record = DistilledUnitRecord::new(
            BANK,
            &item.id,
            format!("h{n:02}"),
            sources,
            HUB_DISTILL_MARKER,
            &item.tx_from,
        );
        store
            .commit_distilled_unit(&item, &record, "agent")
            .unwrap();
        // Stores the hub and sources on the item, where a walk reads them.
        store.update_distilled_unit(&record, "agent").unwrap();
    }
    store
}

/// The item reads of a wave over a chain of `units` that has nothing to write.
fn reads(units: usize) -> usize {
    let seam = CrashSeam::new(chain(units) as Arc<dyn Store>);
    let engine = engine_over(&seam);
    let wave = || {
        engine
            .consolidate_hubs(BANK, &ctx(BANK), &ResolvedRetention::default())
            .unwrap()
    };
    wave();
    let before = seam.item_reads();
    let report = wave();
    assert_eq!(report.revised, [""; 0], "a settled bank");
    seam.item_reads() - before
}

#[test]
fn the_item_reads_of_a_wave_grow_with_the_units_and_not_their_depth() {
    let (short, middle, long) = (reads(4), reads(10), reads(16));
    assert!(
        long - middle <= middle - short,
        "{short} reads for 4 units, {middle} for 10, {long} for 16"
    );
}

/// The wave reads the removal count before each run of questions.
#[test]
fn a_discard_by_another_writer_is_read_by_the_next_run() {
    let store = chain(2);
    let walks = Walks::default();
    let below = store.get_memory_item(BANK, &unit_id(0)).unwrap().unwrap();
    let ask = || {
        walks.refresh(store.as_ref(), BANK).unwrap();
        walks.use_of(store.as_ref(), BANK, &below).unwrap()
    };
    assert_eq!(ask(), SourceUse::Usable);
    store
        .discard_item(BANK, "s0", "gone", "2026-06-02T00:00:00Z", "agent")
        .unwrap();
    assert_ne!(ask(), SourceUse::Usable);
}
