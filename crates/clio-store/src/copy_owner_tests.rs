// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the owner column's encoding and for the guard
//! that keeps every table with a stored sync payload in [`CopyTable`].
//!
//! ## Owns
//! - The encoding cases
//! - The catalog guard on both backends
//!
//! ## Does not own
//! - What an erasure does with an owner (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{CopyOwner, CopyTable};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::sqlite::SqliteStore;

#[test]
fn an_owner_survives_its_column_and_an_unreadable_one_is_unknown() {
    let owner = CopyOwner {
        subjects: vec!["s\"1".into()],
        items: vec!["i-1".into(), "i-2".into()],
    };
    assert_eq!(CopyOwner::decode(Some(&owner.encode())), Some(owner));
    assert_eq!(
        CopyOwner::decode(Some(&CopyOwner::default().encode())),
        Some(CopyOwner::default()),
        "a copy of no one is not a copy of unknown owner"
    );
    for unknown in [None, Some(""), Some("{}"), Some(r#"["s1"]"#)] {
        assert_eq!(CopyOwner::decode(unknown), None, "{unknown:?}");
    }
}

/// The column of each [`CopyTable`] that holds a stored payload. The erasure
/// test in `clio-sync` opens the copies of every variant, so a new variant does
/// not compile until that test reads it.
fn payload_columns() -> String {
    [CopyTable::DeadLetter, CopyTable::Journal]
        .map(|table| match table {
            CopyTable::Journal => "sync_mutations.content_sealed",
            CopyTable::DeadLetter => "sync_dead_letter.envelope_json",
        })
        .join(",")
}

/// What a column that stores a sync payload is named after.
const PAYLOAD_NAMES: [&str; 3] = ["envelope", "payload", "sealed"];

/// The journal statement names the kinds without a subject as the shared list does.
#[test]
fn the_unowned_journal_statement_names_every_kind_without_a_subject() {
    let kinds = crate::OWNERLESS_KINDS
        .map(|kind| format!("'{kind}'"))
        .join(", ");
    let statement = CopyTable::Journal.unowned().1;
    assert!(statement.contains(&format!("entity_kind NOT IN ({kinds})")));
}

/// A table that gains a payload column must join [`CopyTable`], or an erasure
/// would not know of its copies.
#[test]
fn every_table_with_a_payload_column_is_a_copy_table() {
    let names = PAYLOAD_NAMES
        .map(|name| format!("c.name LIKE '%{name}%'"))
        .join(" OR ");
    let store = SqliteStore::open_in_memory(crate::erase_test_support::local_kms()).expect("open");
    let found: String = store
        .with_conn(|conn| {
            conn.query_row(
                &format!(
                    "SELECT group_concat(found) FROM (SELECT t.name || '.' || c.name AS found
                     FROM sqlite_schema t JOIN pragma_table_info(t.name) c
                     WHERE t.type = 'table' AND ({names}) ORDER BY found)"
                ),
                [],
                |row| row.get(0),
            )
            .am("catalog")
        })
        .expect("catalog");
    assert_eq!(found, payload_columns());
}

#[test]
fn pg_every_table_with_a_payload_column_is_a_copy_table() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    drop(schema.open());
    let names = PAYLOAD_NAMES
        .map(|name| format!("column_name LIKE '%{name}%'"))
        .join(" OR ");
    let found = schema
        .query_value(&format!(
            "SELECT string_agg(table_name || '.' || column_name, ',' ORDER BY table_name)
             FROM information_schema.columns
             WHERE table_schema = current_schema() AND ({names})"
        ))
        .expect("catalog");
    assert_eq!(found, Some(payload_columns()));
}
