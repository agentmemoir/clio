// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the MemTree reads answer no text of a
//! discarded item through a unit that was distilled from it.
//!
//! ## Owns
//! - A unit after the discard of a source, before and after the wave that builds it
//!   again
//! - The leaf and the summaries the next write stores
//!
//! ## Does not own
//! - The same reads for the discarded item itself (`memtree_tools_forest_tests`)
//! - What a wave does with a unit that lost a source (`hub_distill_reconcile_tests`)
//!
//! ## Boundary
//!
//! A new state of a unit whose source is discarded should add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::memtree_tools_forest_tests::{Server, texts};
use crate::hub_distill::HubDistillEngine;
use crate::hub_distill::hub_distill_tests::{WAVE_CLOCK_STAMP, ctx, policy, semantic};
use crate::memtree_tools::memtree_tools_tests::BANK;
use clio_config::ranking::RankingEnv;
use clio_config::retention::ResolvedRetention;
use clio_store::{LocalDevKms, PostgresStore, ScopedSchema, lock_pg_test};
use clio_types::ErrorCode;
use std::sync::Arc;

const SECRET: &str = "neighbor n1";

fn engine(server: &Server) -> HubDistillEngine {
    let mut env = RankingEnv::system_defaults();
    env.theta_admit = 0.0;
    let mut engine = HubDistillEngine::with_clock(Arc::clone(&server.store), env, policy(2), 0);
    engine.set_prune_after_distill(false);
    engine
}

/// Run a wave and attach the revision `id` it wrote.
fn wave(server: &Server, engine: &HubDistillEngine, id: &str) {
    let retention = ResolvedRetention::default();
    engine
        .consolidate_hubs(BANK, &ctx(BANK), &retention)
        .expect("wave");
    let written = server.store.get_memory_item(BANK, id).expect("read");
    server.publish(written.expect("the wave wrote the revision"));
    server.maint.refresh_bank(BANK);
}

fn check(server: &Server, flushes: bool) {
    for id in ["hub", "n1", "n2", "n3"] {
        let mut item = semantic(id, BANK, &format!("neighbor {id}"));
        item.updated_at = WAVE_CLOCK_STAMP.to_owned();
        server
            .store
            .create_memory_item(&item, "agent")
            .expect("item");
        server.publish(item);
        if id != "hub" {
            let edge = server.store.reinforce_assoc_edge(BANK, "hub", id, 0, 0.15);
            edge.expect("reinforce");
        }
    }
    let engine = engine(server);
    let first = format!("hub-distill:{BANK}:hub");
    wave(server, &engine, &first);
    let first_leaf = server.leaf_id(&first);
    let held = server.get(&first_leaf).expect("leaf").summary_gist;
    assert!(held.is_some_and(|text| text.contains(SECRET)));

    server.discard("n1");
    let assert_hidden = |when: &str| {
        let nodes = server.query();
        assert!(!texts(&nodes).contains(SECRET), "{when}: {}", texts(&nodes));
        assert_eq!(server.get(&first_leaf), Err(ErrorCode::NotFound), "{when}");
        let root = server.get(&server.root().id).expect("root").summary_gist;
        assert!(!root.is_some_and(|text| text.contains(SECRET)), "{when}");
    };
    assert_hidden("stale");
    server.maint.refresh_bank(BANK);
    assert_hidden("stale and refreshed");

    let second = format!("{first}:v2");
    wave(server, &engine, &second);
    assert_hidden("reconciled");
    let rebuilt = server.get(&server.leaf_id(&second)).expect("leaf");
    assert!(
        rebuilt
            .summary_gist
            .is_some_and(|text| text.contains("neighbor n2"))
    );
    if flushes {
        let root = server.get(&server.root().id).expect("root");
        assert!(root.summary_gist.is_some(), "the summary is built again");
    }
}

#[test]
fn reads_answer_no_discarded_text_through_a_unit() {
    for flushes in [true, false] {
        check(&Server::new(flushes), flushes);
    }
}

#[test]
fn reads_answer_no_discarded_text_through_a_unit_over_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the memtree unit read test") else {
        return;
    };
    let _guard = lock_pg_test();
    for flushes in [true, false] {
        let schema = ScopedSchema::new(&url);
        let store = PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new())).expect("store");
        check(&Server::over(Arc::new(store), flushes), flushes);
    }
}
