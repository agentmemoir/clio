// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the origin mark of a corrected distilled unit crosses
//! sync, on SQLite and Postgres.
//!
//! ## Owns
//! - A peer that keeps the mark of a row written in place of a unit
//!
//! ## Does not own
//! - Which rows a canonical slot reads (`clio-compliance`)
//! - The other effects of an item upsert (`apply_items_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a replica drops the `source_ref` its peer stores.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::ApplyOutcome;
use crate::apply_fixtures::item;
use crate::bank_marker_fixtures::{Node, on_postgres, on_sqlite};
use crate::client_feed::package::item_mutation;
use crate::client_feed_package_fixtures::plain_cfg;
use crate::copy_owner_fixtures::STAMP;
use crate::credential_fixtures::unique_name;
use crate::protocol::OP_UPSERT;
use clio_store::CorrectionSpec;

fn a_replica_keeps_the_origin_of_a_corrected_unit(node: &Node<'_>) {
    let bank = unique_name("b-origin");
    let [unit, corrected] = ["unit", "corrected"].map(|n| format!("{bank}-{n}"));
    let sender = plain_cfg();
    let mut distilled = item(&bank, &unit, "s-origin", STAMP, "a summary");
    distilled.source_ref = Some("hub_distilled".into());
    sender
        .store
        .create_memory_item(&distilled, "agent")
        .expect("unit");
    sender
        .store
        .correct_item(&CorrectionSpec {
            bank_id: bank.clone(),
            prior_item_id: unit,
            new_item: item(&bank, &corrected, "s-origin", STAMP, "reworded"),
            reason: "wording".into(),
            actor: "agent".into(),
            timestamp: STAMP.into(),
        })
        .expect("correct");
    let stored = sender
        .store
        .get_memory_item(&bank, &corrected)
        .expect("read")
        .expect("stored");
    let upsert = item_mutation(&sender, &stored, OP_UPSERT).expect("package");

    assert_eq!(node.apply(&upsert), ApplyOutcome::Applied);
    let held = node
        .store
        .get_memory_item(&bank, &corrected)
        .expect("read")
        .expect("applied");
    assert_eq!(held.source_ref.as_deref(), Some("hub_distilled_correction"));
}

#[test]
fn sqlite_a_replica_keeps_the_origin_of_a_corrected_unit() {
    on_sqlite(a_replica_keeps_the_origin_of_a_corrected_unit);
}

#[test]
fn postgres_a_replica_keeps_the_origin_of_a_corrected_unit() {
    on_postgres(a_replica_keeps_the_origin_of_a_corrected_unit);
}
