// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the archive verdicts that depend on what the
//! archived content itself says: the slot a sealed value names, and a readable
//! change that names no subject. Each runs over a SQLite and a Postgres archive.
//!
//! ## Owns
//! - Content sealed under another slot than the one its bank uses now
//! - A dead letter with content and an owner without a subject
//!
//! ## Does not own
//! - The archive contents and verdicts (`restore_authority_slots_tests`)
//! - The rows that name a slot (`restore_authority_slots_refusal_tests`)
//!
//! ## Boundary
//!
//! A new way for content to name its slot or owner should add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::super::restore_authority_test_support::Scratch;
use super::restore_authority_slots_tests::{Contents, OF_A, OF_B, SHARED_IN_B, assert_verdicts};
use super::{SEALED_COLUMNS, sealed_slot};
use clio_compliance::AuthorityRefusal;

const DENIED: Result<(), AuthorityRefusal> = Err(AuthorityRefusal::DeniedSubject);

/// The bank has a slot of its own without a key, and its item is still sealed under
/// the shared slot, which holds one: a restore would make the item readable.
#[test]
fn content_under_a_live_shared_slot_counts_for_a_bank_with_a_destroyed_slot() {
    let contents = Contents {
        items: &["a", "b"],
        rows: &["a", "b"],
        own: &[("a", false), ("b", false)],
        shared: Some(true),
        sealed_shared: &["a"],
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, DENIED), (OF_B, Ok(()))]);
}

/// Content under a slot without a key is unreadable and refuses nothing.
#[test]
fn content_under_a_destroyed_shared_slot_restores() {
    let contents = Contents {
        items: &["a"],
        rows: &["a"],
        own: &[("a", false)],
        shared: Some(false),
        sealed_shared: &["a"],
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, Ok(())), (SHARED_IN_B, Ok(()))]);
}

/// A dead letter whose item change holds content and names no subject can belong to
/// anyone, so any denial of its bank refuses. One without content restores.
#[test]
fn a_change_that_names_no_subject_is_refused_in_its_bank() {
    let letter = |data| Contents {
        shared: Some(true),
        unnamed_letter: Some(("a", data)),
        ..Contents::default()
    };
    let named_none = letter(r#"{"gist":"text"}"#);
    assert_verdicts(named_none, &[(OF_A, DENIED), (OF_B, Ok(()))]);
    assert_verdicts(letter("{}"), &[(OF_A, Ok(()))]);
}

/// Every sealed column of a table of the store that has a subject is read.
#[test]
fn the_sealed_columns_exist_in_the_store() {
    let kms = std::sync::Arc::new(clio_store::LocalDevKms::new());
    let scratch = Scratch::new("sealed-columns");
    let path = scratch.join("store.db");
    drop(clio_store::SqliteStore::open(&path, kms).expect("store"));
    let connection = rusqlite::Connection::open(&path).expect("open");
    for (table, column) in SEALED_COLUMNS {
        let found: bool = connection
            .query_row(
                "SELECT COUNT(*) = 1 FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column],
                |row| row.get(0),
            )
            .expect("read the columns");
        assert!(found, "{table}.{column}");
    }
}

#[test]
fn a_value_that_is_no_envelope_names_no_slot() {
    assert_eq!(sealed_slot("plain text"), None);
}
