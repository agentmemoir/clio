// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the proof that a store file keeps no bytes of
//! content that a statement replaced or deleted, in its own tables and in the
//! lexical index.
//!
//! ## Owns
//! - The read of the whole file after a clean close
//! - The lexical index of a new file and of a file from an earlier version
//!
//! ## Does not own
//! - Which statements an erasure runs (`sqlite_erase_purge_tests`)
//! - The key store file (`local_kms_db`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::SqliteStore;
use crate::copy_owner_fixtures::{dead_letter, owned_by};
use crate::erase_test_support::{local_kms, memory_item, unique};
use crate::index_store::IndexStore;
use crate::migrate::IntoAmError;
use crate::store::Store;
use crate::sync_store::SyncStore;
use crate::test_unique::scratch_dir;

const ITEM: &str = "indexed";

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

#[test]
fn replaced_and_deleted_content_leaves_no_bytes_in_the_file() {
    let dir = scratch_dir("freed-space");
    let path = dir.join("clio.db");
    let store = SqliteStore::open(&path, local_kms()).expect("open");
    let [bank, replaced, deleted, kept] = ["bank", "replaced", "deleted", "kept"].map(unique);
    let letter = |id: &str, envelope: &str| {
        let mut row = dead_letter(&bank, id, "item", Some(owned_by("subject")));
        row.envelope_json = envelope.into();
        store.dead_letter_open(&row).expect("dead letter");
    };
    for text in [&replaced, &deleted, &kept] {
        letter(text, &text.repeat(8));
    }
    // The refusal of a redelivery takes the content of the stored one.
    letter(&replaced, crate::ERASED_SYNC_PAYLOAD);
    store
        .test_execute(&format!(
            "DELETE FROM sync_dead_letter WHERE sync_mutation_id = '{bank}-{deleted}'"
        ))
        .expect("delete");
    drop(store);

    let bytes = std::fs::read(&path).expect("read the closed file");
    assert!(
        holds(&bytes, &kept),
        "the stored text is readable in the file"
    );
    assert!(!holds(&bytes, &replaced.repeat(2)), "replaced text");
    assert!(!holds(&bytes, &deleted.repeat(2)), "deleted text");
    let _ = std::fs::remove_dir_all(dir);
}

/// The one term that the lexical index holds, as the index stores it: the
/// tokenizer of the table stems the keyed term too, so the text of the document
/// can end in letters that the index lacks.
fn term(store: &SqliteStore) -> String {
    store
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE VIRTUAL TABLE temp.terms USING fts5vocab(main, items_fts, row)",
            )
            .am("test vocabulary")?;
            conn.query_row("SELECT term FROM temp.terms", [], |row| row.get(0))
                .am("test term")
        })
        .expect("indexed term")
}

/// How many segments of the lexical index hold `term`.
fn segments_with(store: &SqliteStore, term: &str) -> i64 {
    store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM items_fts_data WHERE instr(block, CAST(?1 AS BLOB)) > 0",
                [term],
                |row| row.get(0),
            )
            .am("test segments")
        })
        .expect("segments")
}

fn index_one(store: &SqliteStore, bank: &str) -> String {
    store
        .create_memory_item(&memory_item(bank, ITEM, "subject"), "agent")
        .expect("item");
    store
        .put_lexical_doc(bank, ITEM, "zeppelin")
        .expect("lexical document");
    let term = term(store);
    assert_eq!(segments_with(store, &term), 1, "the term is in the index");
    term
}

#[test]
fn a_deleted_document_leaves_no_term_in_the_lexical_index() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("open");
    let term = index_one(&store, "bank");
    assert!(store.delete_lexical_doc("bank", ITEM).expect("delete"));
    assert_eq!(segments_with(&store, &term), 0);
}

#[test]
fn a_file_from_an_earlier_version_deletes_terms_from_its_index_after_an_open() {
    let dir = scratch_dir("freed-terms");
    let path = dir.join("clio.db");
    let kms = local_kms();
    let store = SqliteStore::open(&path, kms.clone()).expect("open");
    store
        .test_execute("INSERT INTO items_fts(items_fts, rank) VALUES('secure-delete', 0)")
        .expect("the setting of an earlier version");
    let term = index_one(&store, "bank");
    drop(store);

    let store = SqliteStore::open(&path, kms).expect("reopen");
    assert!(store.delete_lexical_doc("bank", ITEM).expect("delete"));
    assert_eq!(segments_with(&store, &term), 0);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}
