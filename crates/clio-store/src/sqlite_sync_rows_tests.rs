// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the owner column in the SQLite sync row readers: a stored journal row and dead letter read back the owner they were written with, and no owner when the column holds none or cannot be parsed.
//!
//! ## Owns
//! - SQLite coverage for `copy_owner` in `read_journal_row` and `read_dlq_row`
//!
//! ## Does not own
//! - The column encoding (`copy_owner_tests`)
//! - What an erasure does with an owner (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner::CopyOwner;
use crate::copy_owner_fixtures::{dead_letter, journal};
use crate::erase_test_support::{local_kms, unique};
use crate::sqlite::SqliteStore;
use crate::sync_store::{DeadLetterStatus, SyncStore};

/// The owner read back from the journal row and from the dead letter.
fn read(store: &impl SyncStore, bank: &str, id: &str) -> [Option<CopyOwner>; 2] {
    let mutation = format!("{bank}-{id}");
    let row = store
        .journal_get(bank, &mutation)
        .expect("journal read")
        .expect("row");
    let letter = store
        .dead_letter_list(bank, DeadLetterStatus::Open, 10)
        .expect("dead letters")
        .into_iter()
        .find(|letter| letter.sync_mutation_id == mutation)
        .expect("letter");
    [row.copy_owner, letter.copy_owner]
}

#[test]
fn a_stored_owner_reads_back_and_an_unreadable_one_is_unknown() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let bank = unique("owner-read");
    let both = CopyOwner {
        subjects: vec!["subject".into()],
        items: vec!["item".into()],
        ..CopyOwner::default()
    };
    let cases = [
        ("owned", Some(both)),
        ("no-one", Some(CopyOwner::default())),
        ("unknown", None),
    ];
    for (id, owner) in &cases {
        store
            .journal_append(&journal(&bank, id, "task", owner.clone()))
            .expect("journal");
        store
            .dead_letter_open(&dead_letter(&bank, id, "task", owner.clone()))
            .expect("dead letter");
    }
    for (id, owner) in &cases {
        assert_eq!(
            read(&store, &bank, id),
            [owner.clone(), owner.clone()],
            "{id}"
        );
    }

    for table in ["sync_mutations", "sync_dead_letter"] {
        let sql = format!("UPDATE {table} SET copy_owner = 'not json'");
        store.test_execute(&sql).expect("damage the column");
    }
    assert_eq!(read(&store, &bank, "owned"), [None, None]);
}
