// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a wave does with a distilled unit that
//! reads withhold: it counts as a discarded source and a discarded hub.
//!
//! ## Owns
//! - The wave scenarios, each over SQLite and PostgreSQL
//!
//! ## Does not own
//! - What the read tools return for a withheld unit (`clio-mcp`)
//! - The reconcile decision (`hub_distill_reconcile`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::discard::{DiscardArgs, DiscardVecSink, discard};
use crate::hub_distill::HubDistillEngine;
use crate::hub_distill::hub_distill_tests::{ctx, policy, semantic};
use clio_admission::RankingEnv;
use clio_config::retention::ResolvedRetention;
use clio_store::{
    DistilledUnitRecord, LocalDevKms, PostgresStore, STALE_REVISION_REJECTED, ScopedSchema,
    SqliteStore, Store, lock_pg_test, unit_withheld,
};
use std::sync::Arc;

const BANK: &str = "bank";
const HUB: &str = "hub";
const TOP: &str = "top";
const UNIT: &str = "hub-distill:bank:hub";
const TOP_UNIT: &str = "hub-distill:bank:top";
/// The unit distilled from a cluster whose hub is `UNIT`.
const UNIT_OF_UNIT: &str = "hub-distill:bank:hub-distill:bank:hub";
/// Admits every candidate.
const ADMIT: f64 = 0.0;
/// Refuses every candidate.
const REFUSE: f64 = 1.0;
/// A wave clock later than any removal row: the year 2100.
const AFTER_THE_ROW: i64 = 4_102_444_800_000;

/// One cluster around `HUB` and the unit a first wave distils from it.
struct Waves(Arc<dyn Store>);

impl Waves {
    fn new(store: Arc<dyn Store>) -> Self {
        let waves = Self(store);
        waves.cluster(HUB, ["n1", "n2", "n3"]);
        waves.wave(ADMIT);
        waves
    }

    fn put(&self, id: &str, gist: &str) {
        let mut item = semantic(id, BANK, gist);
        // The wave clock's millisecond, so no source reads as edited.
        item.updated_at = "0".into();
        self.0.create_memory_item(&item, "agent").unwrap();
    }

    fn link(&self, hub: &str, id: &str) {
        self.0.reinforce_assoc_edge(BANK, hub, id, 0, 0.15).unwrap();
    }

    fn add(&self, hub: &str, id: &str) {
        self.put(id, &format!("neighbor {id}"));
        self.link(hub, id);
    }

    fn cluster(&self, hub: &str, sources: [&str; 3]) {
        self.put(hub, &format!("{hub} core"));
        for source in sources {
            self.add(hub, source);
        }
    }

    fn engine(&self, theta: f64) -> HubDistillEngine {
        self.engine_at(theta, 0)
    }

    fn engine_at(&self, theta: f64, now: i64) -> HubDistillEngine {
        let mut env = RankingEnv::system_defaults();
        env.theta_admit = theta;
        let mut engine = HubDistillEngine::with_clock(Arc::clone(&self.0), env, policy(2), now);
        engine.set_prune_after_distill(false);
        engine
    }

    fn wave(&self, theta: f64) {
        self.engine(theta)
            .consolidate_hubs(BANK, &ctx(BANK), &ResolvedRetention::default())
            .unwrap();
    }

    /// Reconcile the unit of `hub` alone.
    fn rebuild(&self, hub: &str, theta: f64) {
        self.engine(theta)
            .distill_hub(BANK, hub, &ctx(BANK), ResolvedRetention::default())
            .unwrap();
    }

    /// What Clio 0.3.2 leaves after a discard, a refused rebuild and then an
    /// admitted one: a removal row with no revision number, the first revision
    /// closed as `revision_rejected`, and a second one written after the row.
    fn rebuilt_by_an_earlier_release(&self) {
        let mut record = self.record(UNIT);
        record.source_ids.retain(|id| id != "n1");
        self.0.update_distilled_unit(&record, "agent").unwrap();
        self.discard("n1");
        record.stale_reason = Some(STALE_REVISION_REJECTED.into());
        record.stale_at = Some("2026-06-02T00:00:00Z".into());
        self.0.update_distilled_unit(&record, "agent").unwrap();
        self.engine_at(ADMIT, AFTER_THE_ROW)
            .distill_hub(BANK, HUB, &ctx(BANK), ResolvedRetention::default())
            .unwrap();
        assert_eq!(self.record(UNIT).revision, 2);
        self.unnumbered_row("n1");
    }

    /// The removal row as Clio 0.3.2 wrote it for `UNIT`.
    fn unnumbered_row(&self, removed_id: &str) {
        let row = serde_json::json!({"removed_id": removed_id});
        self.0
            .record_assoc_audit(
                BANK,
                "hub_distill_source_removed",
                Some(UNIT),
                "agent",
                &row,
            )
            .unwrap();
    }

    /// Distil a second unit that quotes `UNIT`.
    fn quote_unit(&self) {
        self.cluster(TOP, ["m1", "m2", "m3"]);
        self.link(TOP, UNIT);
        self.wave(ADMIT);
        assert!(self.text(TOP_UNIT).contains("neighbor n1"));
    }

    /// The unit quoting `UNIT` reads, and holds nothing of its first revision.
    fn assert_dropped_the_quoted_revision(&self) {
        let record = self.record(TOP_UNIT);
        let current = record.current_revision_item_id();
        assert!(!record.source_ids.contains(&UNIT.to_owned()), "{record:?}");
        assert!(!self.text(&current).contains("neighbor n1"), "{record:?}");
        assert!(!self.withheld(&current), "{record:?}");
    }

    fn discard(&self, id: &str) {
        discard(&DiscardArgs {
            store: self.0.as_ref(),
            ctx: &ctx(BANK),
            item_id: id,
            reason: "withdrawn",
            confirm: true,
            timestamp: "2026-06-02T00:00:00Z",
            sink: &DiscardVecSink::default(),
        })
        .unwrap();
    }

    fn record(&self, unit: &str) -> DistilledUnitRecord {
        self.0.get_distilled_unit(BANK, unit).unwrap().unwrap()
    }

    fn text(&self, id: &str) -> String {
        let item = self.0.get_memory_item(BANK, id).unwrap().unwrap();
        item.gist.unwrap()
    }

    fn withheld(&self, id: &str) -> bool {
        let item = self.0.get_memory_item(BANK, id).unwrap().unwrap();
        unit_withheld(self.0.as_ref(), BANK, &item).unwrap()
    }

    /// Distil a second unit that quotes `UNIT`, then withhold `UNIT`.
    fn quote_then_withhold(&self) {
        self.quote_unit();
        self.discard(HUB);
        assert!(self.withheld(UNIT));
        assert!(!self.withheld(TOP_UNIT), "its wave is still to come");
    }

    /// The record as an earlier release left a refusal that followed a removal.
    fn refuse_as_an_earlier_release(&self) {
        self.discard("n1");
        self.wave(REFUSE);
        let mut record = self.record(UNIT);
        record.stale_reason = Some(STALE_REVISION_REJECTED.into());
        record.stale_detail = Some("below_threshold".into());
        self.0.update_distilled_unit(&record, "agent").unwrap();
    }
}

fn a_wave_takes_no_withheld_unit_as_a_neighbour(waves: &Waves) {
    waves.discard(HUB);
    waves.cluster(TOP, ["m1", "m2", "m3"]);
    waves.link(TOP, UNIT);

    waves.wave(ADMIT);

    assert!(!waves.record(TOP_UNIT).source_ids.contains(&UNIT.to_owned()));
    assert!(!waves.text(TOP_UNIT).contains("hub core"));
}

fn a_unit_quoting_a_withheld_unit_is_rebuilt_without_it(waves: &Waves) {
    waves.quote_then_withhold();

    waves.wave(ADMIT);

    let record = waves.record(TOP_UNIT);
    let current = record.current_revision_item_id();
    assert_eq!(record.revision, 2);
    assert!(!record.source_ids.contains(&UNIT.to_owned()), "{record:?}");
    assert!(!waves.text(&current).contains("hub core"));
    assert!(!waves.withheld(&current));
    // The row an erasure follows to the revision that quoted the dropped claim.
    let trail = waves.0.audit_trail(BANK, TOP_UNIT).unwrap();
    assert!(
        trail
            .events
            .iter()
            .any(|event| event.operation == "hub_distill_source_removed")
    );
}

fn a_unit_quoting_a_withheld_unit_that_cannot_be_rebuilt_is_withheld(waves: &Waves) {
    waves.quote_then_withhold();

    waves.wave(REFUSE);

    assert!(waves.withheld(TOP_UNIT));
}

fn a_unit_whose_hub_is_withheld_is_withheld(waves: &Waves) {
    for source in ["k1", "k2", "k3"] {
        waves.add(UNIT, source);
    }
    waves.wave(ADMIT);
    assert!(!waves.withheld(UNIT_OF_UNIT));
    waves.discard(HUB);

    waves.wave(ADMIT);

    assert!(waves.withheld(UNIT_OF_UNIT));
}

fn a_wave_distils_nothing_from_a_hub_out_of_use(waves: &Waves) {
    waves.discard(HUB);
    for source in ["k1", "k2", "k3"] {
        waves.add(UNIT, source);
    }
    waves.cluster(TOP, ["m1", "m2", "m3"]);
    waves.discard(TOP);

    waves.wave(ADMIT);

    for unit in [TOP_UNIT, UNIT_OF_UNIT] {
        assert!(
            waves.0.get_memory_item(BANK, unit).unwrap().is_none(),
            "{unit}"
        );
    }
}

fn a_removal_keeps_a_refusal_an_earlier_release_recorded(waves: &Waves) {
    waves.refuse_as_an_earlier_release();

    waves.discard("n2");

    assert!(waves.withheld(UNIT));
}

/// A peer holds the snapshot and no audit trail.
fn a_wave_marks_an_earlier_refusal_so_a_peer_withholds_it(waves: &Waves) {
    waves.refuse_as_an_earlier_release();

    waves.wave(REFUSE);

    let item = waves.0.get_memory_item(BANK, UNIT).unwrap().unwrap();
    let snapshot = item.snapshot.unwrap();
    assert_eq!(snapshot["stale_reason"], "source_removed", "{snapshot}");
    assert_eq!(snapshot["rebuild_refused"], true, "{snapshot}");
}

/// Refuse the unit's rebuild, then admit it: the revision quoted is replaced.
fn refuse_then_admit(waves: &Waves) {
    waves.discard("n1");
    waves.wave(REFUSE);
    waves.wave(ADMIT);
    assert_eq!(waves.record(UNIT).revision, 2);
    waves.wave(ADMIT);
}

fn a_replaced_hub_is_not_rebuilt_from(waves: &Waves) {
    for source in ["k1", "k2", "k3"] {
        waves.add(UNIT, source);
    }
    waves.wave(ADMIT);

    refuse_then_admit(waves);

    let record = waves.record(UNIT_OF_UNIT);
    assert!(
        waves.withheld(&record.current_revision_item_id()),
        "{record:?}"
    );
}

fn a_replaced_source_is_not_claimed_again(waves: &Waves) {
    waves.quote_unit();

    refuse_then_admit(waves);

    waves.assert_dropped_the_quoted_revision();
}

fn a_revision_replaced_by_an_ordinary_rebuild_is_dropped(waves: &Waves) {
    waves.quote_unit();
    waves.discard("n1");

    waves.wave(ADMIT);
    waves.wave(ADMIT);

    waves.assert_dropped_the_quoted_revision();
}

/// Rebuilt alone, while the source it quotes still waits.
fn a_waiting_source_is_left_out_and_kept(waves: &Waves) {
    waves.quote_unit();
    waves.discard("n1");

    waves.rebuild(TOP, REFUSE);

    assert_eq!(waves.record(TOP_UNIT).stale_reason, None, "no refusal");

    waves.rebuild(TOP, ADMIT);

    let record = waves.record(TOP_UNIT);
    let current = record.current_revision_item_id();
    assert!(record.source_ids.contains(&UNIT.to_owned()), "{record:?}");
    assert!(!waves.text(&current).contains("neighbor n1"), "{record:?}");
}

fn a_revision_an_earlier_release_replaced_is_not_copied(waves: &Waves) {
    waves.quote_unit();
    for source in ["k1", "k2", "k3"] {
        waves.add(UNIT, source);
    }
    waves.wave(ADMIT);
    let quoting = waves.record(UNIT_OF_UNIT).current_revision_item_id();

    waves.rebuilt_by_an_earlier_release();

    assert!(waves.withheld(UNIT), "the first revision quotes n1");
    assert!(waves.withheld(&quoting), "its hub is that revision");

    waves.wave(ADMIT);

    waves.assert_dropped_the_quoted_revision();
    let current = waves.record(UNIT_OF_UNIT).current_revision_item_id();
    assert!(waves.withheld(&current), "not rebuilt from that revision");
}

fn a_later_revision_reads_after_an_earlier_release_removal(waves: &Waves) {
    waves.rebuilt_by_an_earlier_release();
    let current = waves.record(UNIT).current_revision_item_id();
    assert!(!waves.withheld(&current), "written after the removal");
    waves.add(HUB, "n4");

    for _ in 0..2 {
        waves.wave(REFUSE);

        let record = waves.record(UNIT);
        assert_eq!(
            record.stale_reason.as_deref(),
            Some(STALE_REVISION_REJECTED),
            "no source was removed"
        );
        assert!(!waves.withheld(&current), "{record:?}");
    }
}

fn on_sqlite(scenario: fn(&Waves)) {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("sqlite");
    scenario(&Waves::new(Arc::new(store)));
}

fn on_postgres(scenario: fn(&Waves)) {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the withheld unit waves") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    let store = PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new())).expect("store");
    scenario(&Waves::new(Arc::new(store)));
}

/// One test per scenario and backend, as plain functions of this module.
macro_rules! on_both_backends {
    ($($sqlite:ident $postgres:ident => $scenario:ident),* $(,)?) => {$(
        #[test]
        fn $sqlite() {
            on_sqlite($scenario);
        }

        #[test]
        fn $postgres() {
            on_postgres($scenario);
        }
    )*};
}

on_both_backends!(
    sqlite_neighbour postgres_neighbour => a_wave_takes_no_withheld_unit_as_a_neighbour,
    sqlite_quoting postgres_quoting => a_unit_quoting_a_withheld_unit_is_rebuilt_without_it,
    sqlite_quoting_refused postgres_quoting_refused
        => a_unit_quoting_a_withheld_unit_that_cannot_be_rebuilt_is_withheld,
    sqlite_hub_withheld postgres_hub_withheld => a_unit_whose_hub_is_withheld_is_withheld,
    sqlite_hub_out_of_use postgres_hub_out_of_use => a_wave_distils_nothing_from_a_hub_out_of_use,
    sqlite_refusal_kept postgres_refusal_kept
        => a_removal_keeps_a_refusal_an_earlier_release_recorded,
    sqlite_refusal_marked postgres_refusal_marked
        => a_wave_marks_an_earlier_refusal_so_a_peer_withholds_it,
    sqlite_replaced_hub postgres_replaced_hub => a_replaced_hub_is_not_rebuilt_from,
    sqlite_replaced_source postgres_replaced_source => a_replaced_source_is_not_claimed_again,
    sqlite_ordinary_rebuild postgres_ordinary_rebuild
        => a_revision_replaced_by_an_ordinary_rebuild_is_dropped,
    sqlite_waiting_source postgres_waiting_source => a_waiting_source_is_left_out_and_kept,
    sqlite_unnumbered_removal postgres_unnumbered_removal
        => a_revision_an_earlier_release_replaced_is_not_copied,
    sqlite_later_revision postgres_later_revision
        => a_later_revision_reads_after_an_earlier_release_removal,
);

#[cfg(test)]
#[path = "hub_distill_withheld_earlier_tests.rs"]
mod hub_distill_withheld_earlier_tests;
