// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres test of the journal payload
//! slot: rows an earlier build sealed under the fixed `sync-journal` slot or
//! a generated belief subject move at open to their payload's slot, and a row
//! of a real subject named `sync-journal` stays. Rows of every kind get their
//! own result in one batch, whose key rows are read once.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::journal_seal_slot_tests::{FIXED, append, sealed_of as sealed_in};
use super::{BATCH, reseal_postgres};
use crate::ERASED_SYNC_PAYLOAD;
use crate::dek::{DekProvider, LocalDevKms};
use crate::journal_seal::journal_seal_tests::{open_row, sealed_row, slot_of};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{connect, statements_of};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, shred_own_key, shred_shared_key,
};
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use serde_json::{Value, json};
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

fn sealed_of(store: &PostgresStore, bank: &str, mutation_id: &str) -> String {
    store
        .with_client(|c| {
            c.query_one(
                "SELECT content_sealed FROM sync_mutations \
                 WHERE bank_id = $1 AND sync_mutation_id = $2",
                &[&bank, &mutation_id],
            )
            .am("read journal row")
        })
        .unwrap()
        .get(0)
}

#[test]
fn postgres_journal_rows_move_to_their_payload_slot_at_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-journal");
    let proposition = unique("likes green tea");
    let text_subject = format!("belief:{proposition}");
    let persona = json!({"attr_key": "tone", "value": "dry"});
    let named = json!({"subject_id": "sync-journal", "id": "i-1"});
    let belief = json!({"id": "bel-pj1", "subject_id": text_subject, "proposition": proposition});
    {
        let store = open(&dyn_kms);
        for (id, slot, payload) in [
            ("m-persona", "sync-journal", &persona),
            ("m-named", "sync-journal", &named),
            ("m-belief", text_subject.as_str(), &belief),
        ] {
            let row = sealed_row(kms.as_ref(), &bank, id, slot, payload);
            store.journal_append(&row).unwrap();
        }
    }

    let store = open(&dyn_kms);
    let moved = sealed_of(&store, &bank, "m-persona");
    assert_eq!(
        slot_of(&moved),
        crate::bank_slot(kms.as_ref(), &bank).unwrap()
    );
    assert_eq!(
        slot_of(&sealed_of(&store, &bank, "m-named")),
        "sync-journal"
    );
    let keyed = sealed_of(&store, &bank, "m-belief");
    assert_eq!(slot_of(&keyed), "belief:bel-pj1");
    assert!(!keyed.contains(&proposition));
    kms.destroy_dek("sync-journal").unwrap();
    assert_eq!(open_row(kms.as_ref(), &bank, "m-persona", &moved), persona);
    drop(store);

    let store = open(&dyn_kms);
    assert_eq!(
        sealed_of(&store, &bank, "m-persona"),
        moved,
        "a second open changes nothing"
    );
}

/// The rows of one batch share one read of the key rows, and each row still gets
/// the result of its own bank and subject.
#[test]
fn postgres_one_batch_gives_each_row_its_own_result() {
    on_postgres(|open| {
        let store = open();
        let [bank, apart] = ["b-mix", "b-mix-apart"].map(unique);
        let [plain, own, marked, own_marked, destroyed] =
            ["plain", "own", "marked", "own-marked", "destroyed"].map(unique);
        let text = unique("likes tea");
        let [text_subject, keyed_id] = [format!("belief:{text}"), unique("bel-mix")];
        let item = |subject: &str| json!({"item": {"subject_id": subject}});
        let belief = json!({"id": keyed_id, "subject_id": text_subject, "proposition": text});
        let persona = json!({"attr_key": "tone", "value": "dry"});

        let own_slot = give_own_key(&store, &bank, &own);
        give_own_key(&store, &bank, &own_marked);
        shred_own_key(&store, &bank, &own_marked);
        // The shared marker does not reach a bank with a live key of its own.
        let apart_slot = give_own_key(&store, &apart, &marked);
        shred_shared_key(&store, &marked);
        store.keys().ensure_dek(&destroyed).unwrap();
        store.keys().destroy_dek(&destroyed).unwrap();
        let bank_slot = crate::bank_slot(store.keys(), &bank).unwrap();
        let keyed = format!("belief:{keyed_id}");

        // The bank, the slot before, the payload, and the slot after: `None` for
        // a blanked row.
        let rows: [(&str, &str, Value, Option<&str>); 11] = [
            (&bank, FIXED, item(&plain), Some(&plain)),
            (&bank, FIXED, item(&marked), None),
            (&bank, FIXED, item(&own), Some(&own_slot)),
            (&bank, FIXED, item(FIXED), Some(FIXED)),
            (&apart, FIXED, item(&marked), Some(&apart_slot)),
            (&bank, FIXED, item(&own_marked), None),
            (&apart, FIXED, item(&own_marked), Some(&own_marked)),
            (&bank, FIXED, item(&destroyed), None),
            (&bank, FIXED, persona, Some(&bank_slot)),
            (&bank, &text_subject, belief, Some(&keyed)),
            (&bank, FIXED, item(&plain), Some(&plain)),
        ];
        let ids = rows.each_ref().map(|_| unique("m-mix"));
        for (id, (bank, slot, payload, _)) in ids.iter().zip(&rows) {
            append(&store, bank, id, slot, payload);
        }
        let before = ids.each_ref().map(|id| sealed_in(&store, id));

        let changed = reseal_postgres(&mut connect(), store.keys()).unwrap();
        assert_eq!(changed, rows.len() - 1, "all but the row that stays");
        let after = ids.each_ref().map(|id| sealed_in(&store, id));
        for (n, (bank, from, payload, slot)) in rows.iter().enumerate() {
            let Some(slot) = slot else {
                assert_eq!(after[n], ERASED_SYNC_PAYLOAD, "row {n}");
                continue;
            };
            assert_eq!(slot_of(&after[n]), *slot, "row {n}");
            assert_eq!(after[n] == before[n], from == slot, "row {n}");
            let opened = open_row(store.keys(), bank, &ids[n], &after[n]);
            assert_eq!(opened, *payload, "row {n}");
        }

        reseal_postgres(&mut connect(), store.keys()).unwrap();
        let again = ids.each_ref().map(|id| sealed_in(&store, id));
        assert_eq!(again, after, "a second pass changes nothing");
    });
}

/// A statement for each row made the first open of a large old journal slow.
#[test]
fn postgres_a_batch_locks_and_reads_its_key_rows_once() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-once");
        for n in 0..BATCH {
            let payload = json!({"subject_id": format!("{bank}-s-{n}")});
            append(&store, &bank, &format!("{bank}-m-{n}"), FIXED, &payload);
        }
        let statements = statements_of(|client| {
            assert_eq!(reseal_postgres(client, store.keys()).unwrap(), BATCH);
        });
        let count = |text: &str| statements.iter().filter(|s| s.contains(text)).count();
        assert_eq!(count("UPDATE sync_mutations"), BATCH, "{statements:?}");
        // Rows that other tests left in the journal can add a batch.
        let batches = count("COMMIT");
        let locks = count("pg_advisory_xact_lock");
        assert!(locks <= batches, "{locks} lock statements: {statements:?}");
        let reads = count("FOR UPDATE");
        assert!(
            reads <= 2 * batches,
            "{reads} key row reads: {statements:?}"
        );
    });
}

/// A pass that stops at a later batch keeps the batches before it, and the next
/// pass finishes the rest.
#[test]
fn postgres_a_pass_that_stops_is_finished_by_the_next() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-stop");
        let rows = 2 * BATCH + 1;
        let subject = |n: usize| format!("{bank}-s-{n}");
        for n in 0..rows {
            let payload = json!({"subject_id": subject(n)});
            append(&store, &bank, &format!("{bank}-m-{n}"), FIXED, &payload);
        }
        let left = || {
            let query = "SELECT sync_mutation_id FROM sync_mutations WHERE bank_id = $1
                 AND content_sealed LIKE '{\"subject_id\":\"sync-journal\"%'";
            store.strings(query, &bank).len()
        };
        let mut client = connect();
        client.batch_execute("SET lock_timeout = '200ms'").unwrap();
        let mut other = connect();
        let mut tx = other.transaction().unwrap();
        lock_subject_write_tx(&mut tx, &subject(rows - 1)).unwrap();
        reseal_postgres(&mut client, store.keys()).expect_err("a subject is locked");
        tx.rollback().unwrap();
        let stopped = left();
        assert!((1..rows).contains(&stopped), "{stopped} of {rows} left");

        assert_eq!(reseal_postgres(&mut client, store.keys()).unwrap(), stopped);
        assert_eq!(left(), 0);
    });
}
