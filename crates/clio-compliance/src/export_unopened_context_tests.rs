// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a readable export names each
//! persona and belief context this key store cannot open.
//!
//! ## Owns
//! - The notes of the bank manifest and of one subject's manifest
//!
//! ## Does not own
//! - Which contexts do not open (`clio-store`)
//! - What an erasure leaves out of an export (`export_context_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the contexts a readable export leaves out.

use super::build_payload;
use crate::bundle::ExportContentMode;
use crate::export::{ExportArgs, ExportFilter};
use crate::export_tests::{Fixture, args, belief, ctx, dest_path, pref};
use crate::inventory::InventoryBackend;
use crate::inventory_fixture::{OTHER, SELECTED};
use crate::inventory_map_fixtures::MapFixture;
use crate::test_unique::unique;
use clio_store::{BeliefStore, LocalDevKms, PersonaStore, SqliteStore, SyncStore};
use clio_types::{Actor, BeliefObject, PersonaPreference};
use std::sync::Arc;

/// The manifest notes about contexts, in order.
fn context_notes(args: &ExportArgs<'_>, bank: &str) -> Vec<String> {
    let manifest = build_payload(args, bank).expect("payload").manifest;
    let mut notes = manifest.omissions;
    notes.retain(|note| note.contains("context not opened"));
    assert!(notes.is_empty() || !manifest.complete, "{notes:?}");
    notes.sort_unstable();
    notes
}

#[test]
fn a_readable_export_names_each_context_it_cannot_open() {
    let map = MapFixture::create();
    let bank = map.bank.as_str();
    let open = |kms| SqliteStore::open(&map.db_path, kms).expect("a handle on the database");
    let foreign = open(Arc::new(LocalDevKms::new()));
    for (store, key) in [(&map.store, "open"), (&foreign, "shut")] {
        let state = PersonaPreference {
            key: key.into(),
            context: Some("why".into()),
            ..pref(bank)
        };
        store
            .put_preference_state(&state, "tester")
            .expect("preference");
    }
    let [selected, other] = [SELECTED, OTHER].map(|subject| {
        let row = BeliefObject {
            id: unique("belief"),
            proposition: unique("proposition"),
            subject_id: subject.into(),
            ..belief(bank)
        };
        map.store.create_belief(&row, "tester").expect("belief");
        foreign
            .belief_merge_context(bank, &row.id, "why", None, "tester")
            .expect("context");
        format!("belief context not opened: {}", row.id)
    });
    let f = Fixture {
        store: open(Arc::clone(&map.kms)),
        bank: bank.to_owned(),
        path: dest_path("unopened"),
    };
    let ctx = ctx(&f, Actor::Harness);
    let filter = ExportFilter::default;
    let plaintext = ExportContentMode::DsarPlaintext;

    let whole = args(&f, &ctx, filter(), plaintext);
    let mut every = vec![
        selected.clone(),
        other,
        "persona context not opened: preference shut".to_owned(),
    ];
    every.sort_unstable();
    assert_eq!(context_notes(&whole, bank), every);

    let facts = map.facts();
    let subject = ExportArgs {
        subject_id: Some(SELECTED),
        facts: Some(&facts),
        backend: Some(InventoryBackend::Sqlite),
        ..args(&f, &ctx, filter(), plaintext)
    };
    assert_eq!(context_notes(&subject, bank), [selected]);

    let opaque = args(&f, &ctx, filter(), ExportContentMode::CiphertextBackup);
    assert_eq!(context_notes(&opaque, bank), Vec::<String>::new());
}
