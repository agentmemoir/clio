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

use super::super::restore_authority_sqlite::{DEAD_LETTER_TABLE, JOURNAL_TABLE, OWNER_COLUMN};
use super::super::restore_authority_test_support::Scratch;
use super::restore_authority_slots_tests::{
    Contents, OF_A, OF_B, SHARED_IN_A, SHARED_IN_B, assert_verdicts,
};
use super::sealed_slot;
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

/// A sealed value of a table without a subject column can be all the archive holds of
/// a subject. Its slot names the bank and the subject, so a denial of that pair
/// refuses an archive without a key member, and a denial of another bank does not.
#[test]
fn sealed_content_alone_counts_for_the_pair_its_slot_names() {
    for table in ["sync_mutations", "triples"] {
        let contents = Contents {
            keyless: true,
            slot_table: None,
            sealed_alone: Some((table, "a", false)),
            ..Contents::default()
        };
        let refused = Err(AuthorityRefusal::UnprovenReference);
        assert_verdicts(contents, &[(OF_A, refused), (OF_B, Ok(()))]);
    }
}

/// A denial of the shared slot reaches all content under that slot, also in a bank
/// the denial does not list. That holds for a table without a subject column, and
/// for an item of a bank that got a slot of its own later.
#[test]
fn a_denial_of_the_shared_slot_reaches_sealed_content_of_a_bank_it_does_not_list() {
    let keyless = Contents {
        keyless: true,
        ..Contents::default()
    };
    let alone = |table| Contents {
        slot_table: None,
        sealed_alone: Some((table, "a", true)),
        ..keyless
    };
    let moved = Contents {
        items: &["a"],
        rows: &["a"],
        sealed_shared: &["a"],
        ..keyless
    };
    let refused = Err(AuthorityRefusal::UnprovenReference);
    for contents in [alone("sync_mutations"), alone("triples"), moved] {
        assert_verdicts(
            contents,
            &[
                (OF_A, refused),
                (SHARED_IN_A, refused),
                (SHARED_IN_B, refused),
                (OF_B, Ok(())),
            ],
        );
    }
}

/// The two tables this check reads as sync copies are every table of the store
/// with an owner column.
#[test]
fn every_table_with_an_owner_column_is_read_as_a_sync_copy() {
    let kms = std::sync::Arc::new(clio_store::LocalDevKms::new());
    let scratch = Scratch::new("owner-columns");
    let path = scratch.join("store.db");
    drop(clio_store::SqliteStore::open(&path, kms).expect("store"));
    let connection = rusqlite::Connection::open(&path).expect("open");
    let tables: String = connection
        .query_row(
            "SELECT group_concat(name) FROM (SELECT m.name AS name
             FROM sqlite_master AS m, pragma_table_info(m.name) AS c
             WHERE m.type = 'table' AND c.name = ?1 ORDER BY m.name)",
            [OWNER_COLUMN],
            |row| row.get(0),
        )
        .expect("read the tables");
    assert_eq!(tables, format!("{DEAD_LETTER_TABLE},{JOURNAL_TABLE}"));
}

#[test]
fn a_value_that_is_no_envelope_names_no_slot() {
    assert_eq!(sealed_slot("plain text"), None);
}
