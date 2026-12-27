// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the SQLite sync SQL bodies in `sync_records`: the owner a journal append writes, and the items the change feed leaves out because an erasure emptied them.
//!
//! ## Owns
//! - SQLite coverage for `journal_append_sqlite` and `feed_items_sqlite`
//!
//! ## Does not own
//! - The persona and belief feeds (`sync_records_persona`)
//! - The Postgres twins (`postgres_sync_records`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{feed_items_sqlite, journal_append_sqlite};
use crate::copy_owner_fixtures::{journal, owned_by};
use crate::erase_test_support::{local_kms, memory_item, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::store::Store;

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).expect("sqlite")
}

/// The `copy_owner` column of one journal row, as stored.
fn column(store: &SqliteStore, mutation: &str) -> Option<String> {
    store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT copy_owner FROM sync_mutations WHERE sync_mutation_id = ?1",
                [mutation],
                |row| row.get(0),
            )
            .am("owner column")
        })
        .expect("owner column")
}

#[test]
fn a_journal_append_keeps_the_owner_of_the_first_delivery() {
    let store = store();
    let bank = unique("append-owner");
    let owned = journal(&bank, "owned", "task", Some(owned_by("first")));
    let unknown = journal(&bank, "unknown", "task", None);
    for row in [&owned, &unknown] {
        assert!(journal_append_sqlite(&store, row).expect("append").inserted);
    }
    let again = journal(&bank, "owned", "task", Some(owned_by("second")));
    assert!(
        !journal_append_sqlite(&store, &again)
            .expect("redelivery")
            .inserted
    );

    assert_eq!(
        column(&store, &owned.sync_mutation_id),
        owned_by("first").encode(store.kms().as_ref()).ok()
    );
    assert_eq!(column(&store, &unknown.sync_mutation_id), None);
}

#[test]
fn the_item_feed_leaves_out_what_an_erasure_emptied() {
    let store = store();
    let bank = unique("feed-erased");
    let [kept, emptied, shredded] = ["kept", "emptied", "shredded"].map(unique);
    for id in [&kept, &emptied, &shredded] {
        store
            .create_memory_item(&memory_item(&bank, id, &format!("subject-{id}")), "tester")
            .expect("item");
    }
    let fed = || {
        let mut ids: Vec<String> = feed_items_sqlite(&store, &bank, "1970-01-01T00:00:00Z", 10)
            .expect("feed")
            .into_iter()
            .map(|row| row.entity_id)
            .collect();
        ids.sort();
        ids
    };
    let mut all = vec![kept.clone(), emptied.clone(), shredded.clone()];
    all.sort();
    assert_eq!(fed(), all);

    // Each exclusion alone: a row without content, and a row whose subject key
    // is shredded while its content is still stored.
    store
        .test_execute(&format!(
            "UPDATE items SET content_ciphertext = NULL WHERE id = '{emptied}';
             UPDATE subject_bank_keys SET status = 'shredded', shredded_at = '2026-06-02T00:00:00Z'
             WHERE subject_id = 'subject-{shredded}'"
        ))
        .expect("erase marks");

    assert_eq!(fed(), [kept]);
}
