// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the SQLite sync SQL bodies in `sync_records`: the owner a journal append writes, the items the change feed leaves out because an erasure emptied them, and the place the edge and triple feeds resume at.
//!
//! ## Owns
//! - SQLite coverage for `journal_append_sqlite` and the item, edge and triple feeds
//!
//! ## Does not own
//! - The persona and belief feeds (`sync_records_persona`)
//! - The Postgres twins (`postgres_sync_records`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{feed_assoc_sqlite, feed_items_sqlite, feed_triples_sqlite, journal_append_sqlite};
use crate::copy_owner_fixtures::{journal, owned_by};
use crate::erase_test_support::{local_kms, memory_item, unique};
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store_rows::WM_ENTITY_SEP;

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
        assert!(
            journal_append_sqlite(&store, row, false)
                .expect("append")
                .inserted
        );
    }
    let again = journal(&bank, "owned", "task", Some(owned_by("second")));
    assert!(
        !journal_append_sqlite(&store, &again, false)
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

/// The edge and the triple feed resume strictly after the row a watermark names, also
/// when the next row has the same stamp.
#[test]
fn the_edge_and_triple_feeds_resume_after_the_watermark() {
    let store = store();
    let (bank, item) = (unique("feed-resume"), unique("item"));
    store
        .create_memory_item(&memory_item(&bank, &item, "subject"), "tester")
        .expect("item");
    for id in ["row-1", "row-2"] {
        store
            .test_execute(&format!(
                "INSERT INTO assoc_edges (id, bank_id, source_id, target_id, assoc_kind, weight,
                                          last_updated_at, created_at, updated_at)
                 VALUES ('{id}', '{bank}', '{item}', '{id}', 'explicit', 0.5, 't1', 't1', 't1');
                 INSERT INTO triples (id, bank_id, item_id, subject, predicate, object_ciphertext,
                                      epistemic_kind, valid_from, tx_from, tx_until, created_at)
                 VALUES ('{id}', '{bank}', '{item}', 's', '{id}', 'sealed', 'fact', 't0', 't0',
                         't1', 't0')"
            ))
            .expect("rows");
    }
    let resumed = format!("t1{WM_ENTITY_SEP}row-1");
    for (since, expected) in [("t0", &["row-1", "row-2"][..]), (&resumed, &["row-2"])] {
        let edges = feed_assoc_sqlite(&store, &bank, since, 10).expect("edges");
        let triples = feed_triples_sqlite(&store, &bank, since, 10).expect("triples");
        for (kind, op, fed) in [
            ("assoc_edge", "upsert", edges),
            ("triple", "invalidate", triples),
        ] {
            let ids: Vec<&str> = fed.iter().map(|row| row.entity_id.as_str()).collect();
            assert_eq!(ids, expected, "{kind} since {since}");
            for row in &fed {
                let row = (&*row.entity_kind, &*row.op, &*row.transaction_time);
                assert_eq!(row, (kind, op, "t1"));
            }
        }
    }
}

/// The item feed places a row at the latest of its stamps, whichever column holds it.
#[test]
fn the_item_stamp_is_the_latest_stamp_of_the_row() {
    let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
    let sql = concat!(
        "SELECT ",
        item_stamp!(),
        " FROM (SELECT ?1 AS updated_at, NULL AS created_at, ?2 AS tx_from, \
         ?3 AS tx_until, ?4 AS discarded_at)"
    );
    let stamps = [
        "1798557000000",
        "2026-01-01T00:00:00Z",
        "2026-01-02T00:00:00Z",
        "2026-01-03T00:00:00Z",
    ];
    let ends: Vec<Option<&str>> = std::iter::once(None).chain(stamps.map(Some)).collect();
    for (changed, from) in stamps.iter().flat_map(|c| stamps.map(|f| (*c, f))) {
        for (until, gone) in ends.iter().flat_map(|u| ends.iter().map(|g| (*u, *g))) {
            let got: String = conn
                .query_row(sql, rusqlite::params![changed, from, until, gone], |row| {
                    row.get(0)
                })
                .expect("stamp");
            let latest = [Some(changed), Some(from), until, gone]
                .into_iter()
                .flatten()
                .max();
            assert_eq!(
                Some(got.as_str()),
                latest,
                "{changed} {from} {until:?} {gone:?}"
            );
        }
    }
}
