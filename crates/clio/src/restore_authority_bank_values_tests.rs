// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which rows of an archive name the
//! bank whose persona content or attribute value they hold.
//!
//! ## Owns
//! - Each table of a SQLite payload and of a Postgres dump, copies and audit entries
//!   included
//! - A restore refused by the marker of an erasure after the archive, and only then
//!
//! ## Does not own
//! - Which row holds such a value (`clio_store::holds_bank_value`)
//! - The rule that compares a marker (`clio-compliance`)
//!
//! ## Boundary
//!
//! Tests here break when an archive can bring such rows back after their erasure.
//!
//! Test-only. Never compiled into production builds.

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Built, Scratch, authority, build_postgres_archive, build_sqlite_archive, deployment_salt,
    empty_key_store, sqlite_file,
};
use clio_compliance::{
    ArchiveClaim, AuthorityRefusal, DenialRecord, ErasureJournal, JournalState, MemberFacts,
    SCHEMA_VERSION, check_archive_authority, erased_bank_values_hash,
    tombstone_salt_fingerprint_of,
};

/// One row per kind of row that holds a value of its bank: the table, its columns
/// and the values. The bank comes first.
const ROWS: [(&str, &[&str], &[&str]); 8] = [
    (
        "persona_stable_entries",
        &["bank_id", "value"],
        &["b0", "v"],
    ),
    ("persona_preferences", &["bank_id", "state"], &["b1", "0.5"]),
    ("continuous_state", &["bank_id", "state"], &["b2", "0.5"]),
    (
        "continuous_observations",
        &["bank_id", "value"],
        &["b3", "0.5"],
    ),
    (
        "sync_mutations",
        &["bank_id", "entity_kind", "content_sealed"],
        &["b4", "persona", "sealed"],
    ),
    (
        "sync_dead_letter",
        &["bank_id", "envelope_json"],
        &["b5", r#"{"entity_kind":"persona"}"#],
    ),
    (
        "sync_conflicts",
        &["bank_id", "entity_kind", "entity_id"],
        &["b6", "persona", "tone"],
    ),
    (
        "audit_events",
        &["bank_id", "operation", "item_id", "detail_json"],
        &["b7", "continuous_observe", "", r#"{"observed_value":0.5}"#],
    ),
];

/// A SQLite archive with the rows of [`ROWS`]. An empty value is a NULL.
fn sqlite_archive(scratch: &Scratch, salt: &[u8]) -> Built {
    let statements = ROWS.map(|(table, columns, values)| {
        let columns = columns.join(", ");
        let values: Vec<_> = values
            .iter()
            .map(|value| format!("NULLIF('{value}', '')"))
            .collect();
        format!(
            "CREATE TABLE {table} ({columns}); INSERT INTO {table} VALUES ({});",
            values.join(", ")
        )
    });
    let payload = scratch.join("store.db");
    sqlite_file(&payload, &statements.each_ref().map(String::as_str));
    let key = empty_key_store(scratch);
    build_sqlite_archive(scratch, &payload, Some(&key), Some(authority(salt)), None)
}

/// As [`sqlite_archive`], for a Postgres dump.
fn postgres_archive(scratch: &Scratch, salt: &[u8]) -> Built {
    let text = ROWS.map(|(_, _, values)| {
        let fields = values.iter().map(|v| if v.is_empty() { "\\N" } else { v });
        fields.collect::<Vec<_>>().join("\t") + "\n"
    });
    let mut tables: Vec<_> = ROWS
        .iter()
        .zip(&text)
        .map(|((table, columns, _), text)| (*table, *columns, text.as_bytes()))
        .collect();
    // A dump lists its tables by name.
    tables.sort_unstable();
    build_postgres_archive(scratch, &tables, Some(&empty_key_store(scratch)), salt)
}

/// Every bank of [`ROWS`] is named, and each one alone refuses the restore when its
/// marker is newer than the archive.
fn each_bank_is_named(label: &str, build: fn(&Scratch, &[u8]) -> Built) {
    let scratch = Scratch::new(label);
    let salt = deployment_salt(&scratch);
    let archive = build(&scratch, &salt);
    let classified = classify_archive(&salt, &archive.path, &archive.manifest).expect("classify");
    let check = |marker: &str, generation| {
        let current = JournalState::Current(ErasureJournal {
            schema_version: SCHEMA_VERSION,
            deployment_id: "deploy-1".to_owned(),
            generation: 1,
            salt_fingerprint: Some(tombstone_salt_fingerprint_of(&salt)),
            denials: vec![DenialRecord {
                subject_hash: marker.to_owned(),
                bank: None,
                banks: Vec::new(),
            }],
        });
        let claim = ArchiveClaim {
            deployment_id: "deploy-1".to_owned(),
            generation,
            salt_fingerprint: Some(tombstone_salt_fingerprint_of(&salt)),
        };
        check_archive_authority(&current, Some(&current), &claim, &classified.members)
    };

    for (index, (table, ..)) in ROWS.iter().enumerate() {
        let marker = erased_bank_values_hash(&salt, &format!("b{index}"));
        let named = MemberFacts::BankValues {
            marker: marker.clone(),
        };
        assert!(classified.members.contains(&named), "{table}");
        assert_eq!(
            check(&marker, 0),
            Err(AuthorityRefusal::ErasedBankValues),
            "{table}"
        );
        assert_eq!(
            check(&marker, 1),
            Ok(()),
            "{table}: taken after the erasure"
        );
    }
    let other = erased_bank_values_hash(&salt, "another-bank");
    assert_eq!(check(&other, 0), Ok(()));
}

#[test]
fn a_sqlite_archive_names_the_bank_of_each_value() {
    each_bank_is_named("bank-values-sqlite", sqlite_archive);
}

#[test]
fn a_postgres_archive_names_the_bank_of_each_value() {
    each_bank_is_named("bank-values-dump", postgres_archive);
}
