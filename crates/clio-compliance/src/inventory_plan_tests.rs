// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of what the planned rows say about
//! the key of a bank and subject, on the ledger of a real store of each backend.
//!
//! ## Owns
//! - The `subject_bank_keys` row: its source, its links, and its key path
//! - The key path of every family sealed under a subject key
//!
//! ## Does not own
//! - The family set and the subject-link classes (`inventory_tests`)
//! - The fixture stores, both read-only here
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::inventory::{
    InventoryFacts, InventoryInput, Readability, ScopeInventory, scope_inventory,
};
use crate::inventory_fixture::LedgerFixture;
use crate::inventory_pg_support_tests::open_pg_ledger_fixture;

const SUBJECT_DEK: &str = "subject DEK (subject_keys.dek_ref or subject_bank_keys.dek_ref)";

/// The `subject_bank_keys` row is there, no table is unplanned, and every family
/// sealed under a subject key names both key tables.
fn assert_bank_keys_are_named(ledger: &ScopeInventory) {
    assert!(ledger.unclassified.is_empty(), "{:?}", ledger.unclassified);
    let pair = ledger
        .rows
        .iter()
        .find(|row| row.family == "subject_bank_keys")
        .expect("the ledger has a subject_bank_keys row");
    assert!(!pair.open, "{:?}", pair.open_reason);
    assert_eq!(pair.source, "subject_bank_keys");
    assert_eq!(
        pair.subject_link.as_deref(),
        Some("subject_bank_keys.subject_id (bank link: subject_bank_keys.bank_id)")
    );
    assert_eq!(pair.key_path.as_deref(), Some("subject_bank_keys.dek_ref"));

    // Persona context is sealed under the key of the bank, and the two files
    // are not sealed under one subject's key. Every other sealed row is.
    let sealed: Vec<(&str, &str)> = ledger
        .rows
        .iter()
        .filter(|row| row.readability == Readability::Sealed)
        .filter(|row| {
            !matches!(
                row.family,
                "persona_stable" | "store_file" | "backup_archives"
            )
        })
        .map(|row| (row.family, row.key_path.as_deref().unwrap_or_default()))
        .collect();
    let carrier = format!("carrier item's {SUBJECT_DEK}");
    let journal = format!(
        "server-sealed journal payload: {SUBJECT_DEK}, or bank DEK when it names no subject"
    );
    assert_eq!(
        sealed,
        [
            ("items", SUBJECT_DEK),
            ("triples", carrier.as_str()),
            ("tasks", SUBJECT_DEK),
            ("failures", SUBJECT_DEK),
            ("beliefs", SUBJECT_DEK),
            ("sync_state", journal.as_str()),
        ]
    );
}

#[test]
fn the_sqlite_ledger_names_the_bank_key_of_every_sealed_family() {
    let fixture = LedgerFixture::create();
    assert_bank_keys_are_named(&scope_inventory(&fixture.input(Vec::new(), None)));
}

#[test]
fn postgres_the_ledger_names_the_bank_key_of_every_sealed_family() {
    let (_guard, fixture) = match open_pg_ledger_fixture() {
        Ok(pair) => pair,
        Err(err) => {
            clio_store::pg_skip::unreachable_pg_or_skip("inventory bank key rows", &err);
            return;
        }
    };
    assert_bank_keys_are_named(&scope_inventory(&InventoryInput {
        facts: InventoryFacts::Postgres(fixture.target_state()),
        paths: fixture.paths(),
        declared_copies: Vec::new(),
        peers_enabled: None,
        peer_actions: Vec::new(),
    }));
}
