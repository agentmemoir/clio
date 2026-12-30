// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the read contract of a distilled memory that
//! lost a source to a discard and that no wave can rebuild: `retrieve` leaves
//! it out and `get` does not return its text, on both backends.
//!
//! ## Owns
//! - The three cases no wave can rebuild: the hub discarded, no source left,
//!   and a refused rebuild
//! - The units that must read as before
//!
//! ## Does not own
//! - The rule itself (`clio-store`) and the wave (`clio-write`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use clio_admission::RankingEnv;
use clio_config::retention::ResolvedRetention;
use clio_store::{AssocPolicy, STALE_REVISION_REJECTED, ScopedSchema, lock_pg_test};
use clio_types::{Actor, Bank, EpistemicKind, ItemKind, MemoryItem, OpContext, SemanticCategory};
use clio_write::HubDistillEngine;
use serde_json::{Value, json};
use std::sync::Arc;

const BANK: &str = "withheld";
const HUB: &str = "hub";
const UNIT: &str = "hub-distill:withheld:hub";
const REV2: &str = "hub-distill:withheld:hub:v2";
/// The millisecond the waves are pinned at, so no seeded source reads as edited.
const WAVE_STAMP: &str = "0";
/// Admits every rebuild.
const ADMIT: f64 = 0.0;
/// Refuses every rebuild.
const REFUSE: f64 = 1.0;

/// One hub with three sources and the unit a first wave distils from them.
struct Case {
    state: Arc<McpState>,
}

impl Case {
    fn new(backend: &str, database_url: &str) -> Self {
        let state = McpState::open_with_effective(
            &McpOpenOptions {
                backend: backend.into(),
                database_url: database_url.into(),
                default_bank: BANK.into(),
                default_actor: Actor::Harness,
                ..McpOpenOptions::default()
            },
            &json!({ "mcp": { "tool_profile": "all" } }),
        )
        .expect("state");
        let case = Self { state };
        case.put(HUB, "alpha hub core");
        for source in ["n1", "n2", "n3"] {
            case.add_source(source);
        }
        case.wave(ADMIT);
        case.index(UNIT);
        case.assert_reads_as_current(UNIT);
        case
    }

    fn put(&self, id: &str, gist: &str) {
        let item = MemoryItem {
            id: id.into(),
            bank_id: BANK.into(),
            subject_id: "subject".into(),
            kind: ItemKind::Semantic,
            category: Some(SemanticCategory::Schema),
            episodic_type: None,
            epistemic_kind: EpistemicKind::Fact,
            source_type: None,
            confidence: Some(0.9),
            admission_score: Some(0.6),
            source_ref: Some("turn".into()),
            snapshot: Some(json!({ "entity": id })),
            gist: Some(gist.into()),
            valid_from: "2026-01-01T00:00:00Z".into(),
            valid_until: None,
            tx_from: "2026-01-01T00:00:00Z".into(),
            tx_until: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: WAVE_STAMP.into(),
            context: None,
        };
        self.state.store.create_memory_item(&item, "agent").unwrap();
        self.state.index.put_lexical_doc(BANK, id, gist).unwrap();
    }

    fn add_source(&self, id: &str) {
        self.put(id, &format!("alpha neighbor {id}"));
        self.state
            .store
            .reinforce_assoc_edge(BANK, HUB, id, 0, 0.15)
            .unwrap();
    }

    fn wave(&self, theta: f64) {
        let mut env = RankingEnv::system_defaults();
        env.theta_admit = theta;
        let policy = AssocPolicy {
            hub_degree_limit: 2,
            ..AssocPolicy::default()
        };
        let mut engine =
            HubDistillEngine::with_clock(Arc::clone(&self.state.store), env, policy, 0);
        engine.set_prune_after_distill(false);
        let ctx = OpContext::new(Bank::new(BANK), Actor::Harness);
        engine
            .consolidate_hubs(BANK, &ctx, &ResolvedRetention::default())
            .unwrap();
    }

    /// Make a unit revision findable by `retrieve` without waiting for the drain.
    fn index(&self, id: &str) {
        let item = self.state.store.get_memory_item(BANK, id).unwrap().unwrap();
        let gist = item.gist.unwrap();
        self.state.index.put_lexical_doc(BANK, id, &gist).unwrap();
    }

    fn call(&self, tool: &str, args: &Value) -> Value {
        dispatch(&self.state, tool, args)
    }

    fn discard(&self, id: &str) {
        let out = self.call(
            "discard",
            &json!({"item_id": id, "reason": "withdrawn", "confirm": true,
                   "timestamp": "2026-06-02T00:00:00Z"}),
        );
        assert_eq!(out["ok"], json!(true), "{out}");
    }

    /// Which of the three scopes return `id`: full, consolidated only, and
    /// prefer consolidated.
    fn scopes_returning(&self, id: &str) -> [bool; 3] {
        [
            json!({"recall_scope": "full"}),
            json!({"recall_scope": "consolidated_only"}),
            json!({"prefer_consolidated": true}),
        ]
        .map(|mut args| {
            args["query"] = json!("alpha");
            args["limit"] = json!(20);
            let out = self.call("retrieve", &args);
            assert_eq!(out["ok"], json!(true), "{out}");
            out["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["item_id"] == json!(id))
        })
    }

    /// The preview the noise audit shows for one item: null for none, and for
    /// an item the audit does not list, as a closed revision.
    fn preview(&self, id: &str) -> Value {
        let out = self.call("hygiene_audit", &json!({"min_score": 0.0, "limit": 200}));
        let candidates = out["candidates"].as_array().expect("candidates");
        let candidate = candidates.iter().find(|c| c["item_id"] == json!(id));
        candidate.map_or(Value::Null, |found| found["preview"].clone())
    }

    /// The text each version of the correction chain reports.
    fn history(&self, id: &str) -> Vec<Value> {
        let out = self.call("temporal_history", &json!({"target": format!("item:{id}")}));
        let versions = out["versions"].as_array().expect("versions");
        versions.iter().map(|v| v["text"].clone()).collect()
    }

    fn assert_text_returned(&self, id: &str) {
        assert!(self.history(id).last().unwrap().is_string(), "history {id}");
        assert!(self.preview(id).is_string(), "preview {id}");
        let got = self.call("get", &json!({"item_id": id}));
        assert!(got["gist"].is_string(), "get {id}: {got}");
        let gist = self.call("get_gist", &json!({"item_id": id}));
        assert!(gist["gist"].is_string(), "get_gist {id}: {gist}");
    }

    fn assert_reads_as_current(&self, id: &str) {
        assert_eq!(self.scopes_returning(id), [true, true, true], "{id}");
        self.assert_text_returned(id);
    }

    /// Stale for a removed source, with a wave still to come.
    fn assert_waits_for_its_wave(&self, id: &str) {
        assert_eq!(self.scopes_returning(id), [true, false, true], "{id}");
        self.assert_text_returned(id);
    }

    fn assert_withheld(&self, id: &str) {
        assert_eq!(self.scopes_returning(id), [false, false, false], "{id}");
        self.assert_text_withheld(id);
    }

    fn assert_text_withheld(&self, id: &str) {
        let got = self.call("get", &json!({"item_id": id}));
        assert_eq!(got["ok"], json!(true), "the row still reads by id: {got}");
        assert_eq!(got["gist"], Value::Null, "{got}");
        let text = got.to_string();
        assert!(
            !text.contains("neighbor n") && !text.contains("hub core"),
            "{got}"
        );
        let gist = self.call("get_gist", &json!({"item_id": id}));
        assert_eq!(gist["message"], json!("gist_missing"), "{gist}");
        assert_eq!(self.preview(id), Value::Null, "preview {id}");
        let history = self.history(id);
        assert!(
            history.iter().all(Value::is_null),
            "history {id}: {history:?}"
        );
    }
}

fn a_unit_whose_hub_was_discarded(case: &Case) {
    case.discard(HUB);
    case.assert_withheld(UNIT);
    case.wave(ADMIT);
    case.assert_withheld(UNIT);
}

fn a_unit_with_no_source_left(case: &Case) {
    case.discard("n1");
    case.discard("n2");
    case.assert_waits_for_its_wave(UNIT);
    case.discard("n3");
    case.assert_withheld(UNIT);
    case.wave(ADMIT);
    case.assert_withheld(UNIT);
}

fn a_unit_whose_rebuild_was_refused(case: &Case) {
    case.discard("n1");
    case.assert_waits_for_its_wave(UNIT);
    case.wave(REFUSE);
    case.assert_withheld(UNIT);
    case.wave(REFUSE);
    case.assert_withheld(UNIT);
    case.discard("n2");
    case.assert_withheld(UNIT);
    case.wave(ADMIT);
    case.index(REV2);
    case.assert_reads_as_current(REV2);
    let rebuilt = case.call("get", &json!({"item_id": REV2}));
    let gist = rebuilt["gist"].as_str().unwrap();
    assert!(
        gist.contains("neighbor n3") && !gist.contains("neighbor n1"),
        "{gist}"
    );
}

fn an_earlier_revision_of_a_withheld_unit(case: &Case) {
    case.add_source("n4");
    case.wave(ADMIT);
    case.index(REV2);
    case.discard("n1");
    case.wave(REFUSE);
    case.assert_withheld(REV2);
    case.assert_text_withheld(UNIT);
}

/// A replaced revision keeps the state it closed with, whatever its unit reads
/// after the rebuild.
fn a_revision_replaced_after_a_removal(case: &Case) {
    case.discard("n1");
    case.wave(ADMIT);
    case.index(REV2);

    let got = case.call("get", &json!({"item_id": UNIT}));
    assert_eq!(got["gist"], Value::Null, "{got}");
    let gist = case.call("get_gist", &json!({"item_id": UNIT}));
    assert_eq!(gist["message"], json!("gist_missing"), "{gist}");
    let history = case.history(UNIT);
    let texts: Vec<bool> = history.iter().map(Value::is_string).collect();
    assert_eq!(texts, [false, true], "{history:?}");
    case.assert_reads_as_current(REV2);
}

/// Releases before this rule wrote `revision_rejected` over `source_removed`.
fn a_refusal_recorded_by_an_earlier_release(case: &Case) {
    case.discard("n1");
    let store = &case.state.store;
    let mut record = store.get_distilled_unit(BANK, UNIT).unwrap().unwrap();
    record.stale_reason = Some(STALE_REVISION_REJECTED.into());
    record.stale_detail = Some("below_threshold".into());
    store.update_distilled_unit(&record, "agent").unwrap();
    case.assert_withheld(UNIT);
}

fn a_refused_rebuild_with_no_removal_reads_as_before(case: &Case) {
    case.add_source("n4");
    case.wave(REFUSE);
    let got = case.call("get", &json!({"item_id": UNIT}));
    assert_eq!(
        got["freshness"]["stale_reason"],
        json!("revision_rejected"),
        "{got}"
    );
    case.assert_reads_as_current(UNIT);
}

fn a_unit_whose_source_changed_reads_as_before(case: &Case) {
    let store = &case.state.store;
    let mut edited = store.get_memory_item(BANK, "n1").unwrap().unwrap();
    edited.updated_at = "2026-06-01T00:00:00Z".into();
    store.update_memory_item(&edited, "agent").unwrap();
    case.wave(ADMIT);
    let got = case.call("get", &json!({"item_id": UNIT}));
    assert_eq!(
        got["freshness"]["stale_reason"],
        json!("source_changed"),
        "{got}"
    );
    case.assert_reads_as_current(UNIT);
}

fn on_sqlite(scenario: fn(&Case)) {
    scenario(&Case::new("sqlite", "sqlite::memory:"));
}

fn on_postgres(scenario: fn(&Case)) {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the withheld unit reads") else {
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    scenario(&Case::new("postgres", schema.url()));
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
    sqlite_hub_discarded postgres_hub_discarded => a_unit_whose_hub_was_discarded,
    sqlite_no_source_left postgres_no_source_left => a_unit_with_no_source_left,
    sqlite_rebuild_refused postgres_rebuild_refused => a_unit_whose_rebuild_was_refused,
    sqlite_earlier_revision postgres_earlier_revision => an_earlier_revision_of_a_withheld_unit,
    sqlite_replaced_revision postgres_replaced_revision => a_revision_replaced_after_a_removal,
    sqlite_refused_by_an_earlier_release postgres_refused_by_an_earlier_release
        => a_refusal_recorded_by_an_earlier_release,
    sqlite_refused_without_removal postgres_refused_without_removal
        => a_refused_rebuild_with_no_removal_reads_as_before,
    sqlite_source_changed postgres_source_changed => a_unit_whose_source_changed_reads_as_before,
);
