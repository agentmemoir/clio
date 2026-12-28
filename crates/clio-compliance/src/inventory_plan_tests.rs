// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of what the planned rows say about
//! the keys that seal stored data: on the ledger of a real store of each
//! backend, and against the sealed columns of the schema.
//!
//! ## Owns
//! - The key path of every row that names one
//! - The `subject_bank_keys` row: its source, its links, and its key path
//! - The list of sealed schema columns and the key each row must name
//! - The declared action of the bank-scoped value tables and the kept records
//!
//! ## Does not own
//! - The family set and the subject-link classes (`inventory_tests`)
//! - The fixture stores, both read-only here
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::ROW_PLAN;
use crate::inventory::{
    InventoryFacts, InventoryInput, RetentionAction, ScopeInventory, scope_inventory,
};
use crate::inventory_fixture::LedgerFixture;
use crate::inventory_pg_support_tests::open_pg_ledger_fixture;

const SUBJECT_DEK: &str = "subject DEK (subject_keys.dek_ref or subject_bank_keys.dek_ref)";

/// The schema files that create tables.
const SCHEMA: [&str; 4] = [
    include_str!("../../../sql/001_core.sql"),
    include_str!("../../../sql/002_vectors_postgres.sql"),
    include_str!("../../../sql/002_vectors_sqlite.sql"),
    include_str!("../../../sql/003_local_compliance_slots.sql"),
];

/// Every sealed column that the name scan finds, and a key that the row of its table must name.
const SEALED_COLUMNS: [(&str, &str, &str); 13] = [
    ("items", "content_ciphertext", "subject DEK"),
    ("triples", "object_ciphertext", "subject DEK"),
    ("task_records", "definition_cipher", "subject DEK"),
    ("task_records", "steps_cipher", "subject DEK"),
    ("failure_records", "what_failed_cipher", "subject DEK"),
    ("failure_records", "lesson_cipher", "subject DEK"),
    ("beliefs", "proposition_ciphertext", "subject DEK"),
    ("beliefs", "context_cipher", "subject DEK"),
    ("persona_stable_entries", "value_cipher", "bank DEK"),
    ("persona_stable_entries", "context_cipher", "bank DEK"),
    ("persona_preferences", "context_cipher", "bank DEK"),
    ("memtree_nodes", "summary_gist", "bank DEK"),
    ("sync_mutations", "content_sealed", "peer sync key"),
];

/// Sealed columns that the name scan cannot find, listed by hand. `envelope_json`
/// holds a sealed dead-letter payload, and its name does not say so.
const SEALED_BY_HAND: [(&str, &str, &str); 1] =
    [("sync_dead_letter", "envelope_json", "dead-letter payload")];

/// The schema columns whose name says they hold sealed data.
fn sealed_schema_columns() -> Vec<(&'static str, &'static str)> {
    let mut table = None;
    let mut found = Vec::new();
    for line in SCHEMA.iter().flat_map(|sql| sql.lines()) {
        if let Some(name) = line.strip_prefix("CREATE TABLE IF NOT EXISTS ") {
            table = name.split_whitespace().next();
        } else if line.starts_with(");") {
            table = None;
        } else if let (Some(table), Some(column)) = (table, line.split_whitespace().next())
            && (column.ends_with("_cipher")
                || column.ends_with("_ciphertext")
                || column.ends_with("_sealed")
                || column == "summary_gist")
        {
            found.push((table, column));
        }
    }
    found
}

#[test]
fn every_sealed_column_of_the_schema_has_a_row_that_names_its_key() {
    let listed: Vec<_> = SEALED_COLUMNS.iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(sealed_schema_columns(), listed);
    for (table, column, key) in SEALED_COLUMNS.into_iter().chain(SEALED_BY_HAND) {
        let row = ROW_PLAN
            .iter()
            .find(|row| row.tables.contains(&table))
            .unwrap_or_else(|| panic!("no ledger row lists {table}"));
        assert!(
            row.key_path.is_some_and(|path| path.contains(key)),
            "{table}.{column}: {:?} does not name the {key}",
            row.key_path
        );
    }
}

/// The `subject_bank_keys` row is there, no table is unplanned, and every row
/// that names a key names the whole of it.
fn assert_keys_are_named(ledger: &ScopeInventory) {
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

    let keyed: Vec<(&str, &str)> = ledger
        .rows
        .iter()
        .filter_map(|row| Some((row.family, row.key_path.as_deref()?)))
        .collect();
    let carrier = format!("carrier item's {SUBJECT_DEK}");
    let client = "client-sealed journal and dead-letter payload: peer sync key";
    let journal = format!(
        "server-sealed journal and dead-letter payload: {SUBJECT_DEK}, or bank DEK when it names no subject; {client}"
    );
    let store_file = format!("subject DEKs and bank DEKs held in the per-store key file; {client}");
    assert_eq!(
        keyed,
        [
            ("items", SUBJECT_DEK),
            ("triples", carrier.as_str()),
            ("persona_stable", "bank DEK"),
            ("persona_preferences", "context_cipher: bank DEK"),
            ("tasks", SUBJECT_DEK),
            ("failures", SUBJECT_DEK),
            ("beliefs", SUBJECT_DEK),
            (
                "derived_item_structures",
                "memtree_nodes.summary_gist: bank DEK"
            ),
            ("sync_state", journal.as_str()),
            ("subject_keys", "subject_keys.dek_ref"),
            ("subject_bank_keys", "subject_bank_keys.dek_ref"),
            ("store_file", store_file.as_str()),
            ("kms_file", "the file itself (DEK material at rest)"),
            (
                "backup_archives",
                "the key file an archive carries beside the store payload"
            ),
        ]
    );
}

#[test]
fn the_action_of_a_table_is_what_an_erasure_does_to_its_rows() {
    let action = |table: &str| {
        let row = ROW_PLAN.iter().find(|row| row.tables.contains(&table));
        row.expect(table).action
    };
    for table in [
        "persona_stable_entries",
        "persona_preferences",
        "continuous_state",
        "continuous_observations",
    ] {
        assert_eq!(action(table), RetentionAction::Erase, "{table}");
    }
    for table in [
        "banks",
        "attribute_schemas",
        "schema_settings",
        "durable_requests",
    ] {
        assert_eq!(action(table), RetentionAction::Retain, "{table}");
    }
}

#[test]
fn the_sqlite_ledger_names_the_key_of_every_keyed_row() {
    let fixture = LedgerFixture::create();
    assert_keys_are_named(&scope_inventory(&fixture.input(Vec::new(), None)));
}

#[test]
fn postgres_the_ledger_names_the_key_of_every_keyed_row() {
    let (_guard, fixture) = match open_pg_ledger_fixture() {
        Ok(pair) => pair,
        Err(err) => {
            clio_store::pg_skip::unreachable_pg_or_skip("inventory key rows", &err);
            return;
        }
    };
    assert_keys_are_named(&scope_inventory(&InventoryInput {
        facts: InventoryFacts::Postgres(fixture.target_state()),
        paths: fixture.paths(),
        declared_copies: Vec::new(),
        peers_enabled: None,
        peer_actions: Vec::new(),
    }));
}
