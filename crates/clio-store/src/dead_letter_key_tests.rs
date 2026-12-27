// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that two banks keep their dead letters of one mutation id
//! apart, on both backends, and that a store of an earlier release gets there.
//!
//! ## Owns
//! - Opening, discarding, refusing, and erasing one id that two banks hold
//! - The upgrade of the key, and of the rows a refusal in another bank took over
//!
//! ## Does not own
//! - The rules of one row (`sqlite_sync_state_tests`, `refused_push_tests`)
//! - Which copies an erasure takes (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the dead-letter key.

use crate::REFUSED_SYNC_PAYLOAD;
use crate::compliance_store::ComplianceStore;
use crate::copy_owner_fixtures::{dead_letter, owned_by};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{local_kms, memory_item, on_shared_slot, spec};
use crate::pg_scoped_schema::ScopedSchema;
use crate::shared_slot_test_support::RELEASED_SCHEMA;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncStore};

const ID: &str = "one-id";
const LATER: &str = "2026-01-02T00:00:00Z";

/// The change `ID` of `bank`, a plaintext task of `subject`.
fn change(bank: &str, subject: &str) -> SyncDeadLetterRow {
    let mut row = dead_letter(bank, "", "task", None);
    row.sync_mutation_id = ID.into();
    row.envelope_json = serde_json::json!({
        "bank": bank,
        "entity_kind": "task",
        "entity_id": "t",
        "content": {"mode": "plain", "data": {"item": {"subject_id": subject}}},
    })
    .to_string();
    row
}

fn rows(store: &dyn SyncStore, bank: &str, status: DeadLetterStatus) -> Vec<SyncDeadLetterRow> {
    store.dead_letter_list(bank, status, 10).expect("list")
}

fn open_row(store: &dyn SyncStore, bank: &str) -> SyncDeadLetterRow {
    let mut open = rows(store, bank, DeadLetterStatus::Open);
    assert_eq!(open.len(), 1, "{bank}: {open:?}");
    open.remove(0)
}

/// A refusal, a discard, and an erasure in one bank leave the row of the other.
fn two_banks_hold_one_id_apart(store: &(impl SyncStore + ComplianceStore)) {
    store.dead_letter_open(&change("a", "s-a")).expect("a");
    let kept = open_row(store, "a");
    let mut later = change("b", "s-b");
    later.first_seen = LATER.into();
    later.copy_owner = Some(owned_by("s-b"));
    store.dead_letter_open(&later).expect("b");
    let mut refused = change("c", "s-c");
    refused.envelope_json = REFUSED_SYNC_PAYLOAD.into();
    assert!(store.dead_letter_open_refused(&refused).expect("c"));

    assert_eq!(open_row(store, "a"), kept);
    let in_b = open_row(store, "b");
    assert_eq!(in_b.envelope_json, later.envelope_json);
    assert_eq!(in_b.first_seen, LATER);
    assert_eq!(store.dead_letter_open_banks(ID).unwrap(), ["a", "b", "c"]);

    assert!(store.dead_letter_ack_skip("c", ID, LATER).expect("ack"));
    let status = |bank: &str| store.dead_letter_status(bank, ID).expect("status");
    assert_eq!(status("a"), Some(DeadLetterStatus::Open));
    assert_eq!(status("c"), Some(DeadLetterStatus::AckedSkip));
    assert_eq!(status("d"), None);
    assert!(!store.dead_letter_ack_skip("d", ID, LATER).expect("none"));
    assert_eq!(store.dead_letter_open_banks(ID).unwrap(), ["a", "b"]);

    store
        .erase_subject(&spec("b", "s-b", "r-1"))
        .expect("erase");
    assert_eq!(
        open_row(store, "b").envelope_json,
        crate::ERASED_SYNC_PAYLOAD
    );
    assert_eq!(open_row(store, "a"), kept);
}

#[test]
fn sqlite_two_banks_hold_one_id_apart() {
    two_banks_hold_one_id_apart(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_two_banks_hold_one_id_apart() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    two_banks_hold_one_id_apart(&schema.open());
}

/// A row without content takes the reason of a later refusal and none of its text.
fn a_row_without_content_takes_no_new_text(store: &(impl SyncStore + ComplianceStore)) {
    let mut pulled = change("a", "s-a");
    pulled.detail = "refusal text".into();
    pulled.last_error = Some("refusal text".into());
    store.dead_letter_open(&pulled).expect("open");
    store
        .erase_subject(&spec("a", "s-a", "r-1"))
        .expect("erase");
    let mut refused = change("b", "s-b");
    refused.envelope_json = REFUSED_SYNC_PAYLOAD.into();
    assert!(store.dead_letter_open_refused(&refused).expect("refuse"));

    pulled.reason_code = "later".into();
    store.dead_letter_open(&pulled).expect("reopen");
    let mut pushed = pulled.clone();
    pushed.envelope_json = REFUSED_SYNC_PAYLOAD.into();
    assert!(store.dead_letter_open_refused(&pushed).expect("push"));
    pulled.bank_id = "b".into();
    store.dead_letter_open(&pulled).expect("reopen refused");

    for (bank, detail) in [("a", "content erased"), ("b", refused.detail.as_str())] {
        let row = open_row(store, bank);
        assert_eq!(row.reason_code, "later", "{bank}");
        assert_eq!((row.detail.as_str(), row.last_error), (detail, None));
    }
}

#[test]
fn sqlite_a_row_without_content_takes_no_new_text() {
    a_row_without_content_takes_no_new_text(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_row_without_content_takes_no_new_text() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    a_row_without_content_takes_no_new_text(&schema.open());
}

/// A persona erasure reads the envelopes of its bank, so it must also write only
/// there.
fn a_persona_erasure_stays_in_its_bank(store: &(impl SyncStore + ComplianceStore)) {
    for bank in ["a", "b"] {
        let mut row = dead_letter(bank, "", "persona", Some(owned_by("s-a")));
        row.sync_mutation_id = ID.into();
        if bank == "b" {
            row.copy_owner = Some(owned_by("s-b"));
        }
        store.dead_letter_open(&row).expect("open");
    }
    let kept = open_row(store, "b");
    store
        .erase_subject(&spec("a", "s-a", "r-1"))
        .expect("erase");
    assert_eq!(
        open_row(store, "a").envelope_json,
        crate::ERASED_SYNC_PAYLOAD
    );
    assert_eq!(open_row(store, "b"), kept);
}

#[test]
fn sqlite_a_persona_erasure_stays_in_its_bank() {
    a_persona_erasure_stays_in_its_bank(&SqliteStore::open_in_memory(local_kms()).unwrap());
}

#[test]
fn postgres_a_persona_erasure_stays_in_its_bank() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    a_persona_erasure_stays_in_its_bank(&schema.open());
}

/// What a store of an earlier release holds after its first open: no content and no
/// text of any row, and an open row in the bank of each change another bank held.
fn an_open_converts_the_rows_of_an_earlier_release(
    open: &dyn Fn() -> Box<dyn SyncStore>,
    execute: &dyn Fn(&str),
) {
    let store = open();
    let stored = |id: &str, bank: &str, envelope: String| SyncDeadLetterRow {
        sync_mutation_id: id.into(),
        bank_id: bank.into(),
        envelope_json: envelope,
        // The last refusal of the id wrote the text, whichever bank it was for.
        detail: "refusal text of b".into(),
        last_error: Some("refusal text of b".into()),
        ..change(bank, "s-a")
    };
    let of = |bank: &str| change(bank, "s").envelope_json;
    for row in [
        stored("acked", "a", of("a")),
        stored("erased", "a", crate::ERASED_SYNC_PAYLOAD.into()),
        stored("no-json", "a", "not json".into()),
        stored("refused", "a", REFUSED_SYNC_PAYLOAD.into()),
        stored("shared", "a", of("a")),
        // A stale push of a change of `b`, under the bank the request named.
        stored("stale", "a", of("b")),
    ] {
        store.dead_letter_open(&row).expect("open");
    }
    for id in ["acked", "stale"] {
        assert!(store.dead_letter_ack_skip("a", id, LATER).expect("ack"));
    }
    drop(store);
    execute(RELEASED_SCHEMA);

    let refused = ("refused".into(), REFUSED_SYNC_PAYLOAD.into(), blank("").2);
    let mut in_a = ["erased", "no-json", "shared", "stale"].map(blank).to_vec();
    in_a.insert(2, refused);
    for _ in 0..2 {
        let store = open();
        assert_eq!(contents(&*store, "a"), in_a);
        assert_eq!(contents(&*store, "b"), [blank("stale")]);
        let acked = rows(&*store, "a", DeadLetterStatus::AckedSkip);
        assert_eq!(acked.len(), 1);
        assert_eq!(acked[0].detail, blank("").2);
        for row in rows(&*store, "a", DeadLetterStatus::Open)
            .iter()
            .chain(&acked)
        {
            assert_eq!(row.last_error, None, "{}", row.sync_mutation_id);
        }
    }
    let store = open();
    assert!(store.dead_letter_ack_skip("b", "stale", LATER).expect("b"));
    store.dead_letter_open(&change("c", "s-c")).expect("later");
    let kept = open_row(&*store, "c");
    drop(store);
    assert_eq!(open_row(&*open(), "c"), kept);
}

#[test]
fn sqlite_an_open_converts_the_rows_of_an_earlier_release() {
    let dir = crate::test_unique::scratch_dir("clio-store-dead-letter-rows");
    let path = dir.join("store.db");
    an_open_converts_the_rows_of_an_earlier_release(
        &|| Box::new(SqliteStore::open(&path, local_kms()).expect("open")),
        &|sql| {
            let store = SqliteStore::open(&path, local_kms()).expect("open");
            store.test_execute(sql).expect("released");
        },
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn postgres_an_open_converts_the_rows_of_an_earlier_release() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    an_open_converts_the_rows_of_an_earlier_release(&|| Box::new(schema.open()), &|sql| {
        schema.execute(sql).expect("released");
    });
}

/// The rebuild keeps every row, puts the index and the triggers back, the store
/// gate included, and does not run again.
#[test]
fn sqlite_an_open_gives_a_released_table_the_bank_in_its_key() {
    let dir = crate::test_unique::scratch_dir("clio-store-dead-letter-key");
    let path = dir.join("store.db");
    let open = || SqliteStore::open(&path, local_kms()).expect("open");
    let schema = |store: &SqliteStore| -> Vec<String> {
        store
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT name || coalesce(sql, '') FROM sqlite_master
                         WHERE tbl_name LIKE 'sync_dead_letter%' ORDER BY name",
                    )
                    .unwrap();
                let rows = stmt.query_map([], |row| row.get(0)).unwrap();
                Ok(rows.collect::<Result<_, _>>().unwrap())
            })
            .unwrap()
    };
    let store = open();
    let fresh = schema(&store);
    store.dead_letter_open(&change("a", "s-a")).expect("a");
    store.test_execute(RELEASED_SCHEMA).expect("released");
    assert_ne!(schema(&store), fresh);
    drop(store);

    for _ in 0..2 {
        let store = open();
        assert_eq!(schema(&store), fresh);
        assert_eq!(contents(&store, "a"), [blank(ID)]);
    }
    let store = open();
    store.dead_letter_open(&change("b", "s-b")).expect("b");
    assert_eq!(store.dead_letter_open_banks(ID).unwrap(), ["a", "b"]);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the released Postgres store did when `bank` refused an id that another
/// bank held: the row took the bank and kept the envelope.
fn taken_over(bank: &str, id: &str, status: &str) -> String {
    format!(
        "UPDATE sync_dead_letter SET bank_id = '{bank}', detail = 'text of {bank}',
           last_error = 'text of {bank}', status = '{status}' WHERE sync_mutation_id = '{id}';"
    )
}

fn contents(store: &dyn SyncStore, bank: &str) -> Vec<(String, String, String)> {
    let mut all: Vec<_> = rows(store, bank, DeadLetterStatus::Open)
        .into_iter()
        .map(|row| (row.sync_mutation_id, row.envelope_json, row.detail))
        .collect();
    all.sort();
    all
}

fn blank(id: &str) -> (String, String, String) {
    (
        id.into(),
        crate::ERASED_SYNC_PAYLOAD.into(),
        "content erased".into(),
    )
}

/// The change of bank `a` goes back to it, a later pull writes no text on it, and
/// the store gate holds on the table.
#[test]
fn postgres_an_open_returns_a_change_to_its_bank() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let taken = change("a", "s-a");
    store.dead_letter_open(&taken).expect("open");
    drop(store);
    schema.execute(RELEASED_SCHEMA).expect("released");
    schema
        .execute(&taken_over("b", ID, "acked_skip"))
        .expect("taken over");

    let store = schema.open();
    assert_eq!(contents(&store, "a"), [blank(ID)]);
    assert_eq!(open_row(&store, "a").first_seen, taken.first_seen);
    assert_eq!(contents(&store, "b"), [blank(ID)]);
    let mut pulled = taken;
    pulled.detail = "refusal text".into();
    store.dead_letter_open(&pulled).expect("next pull");
    assert_eq!(contents(&store, "a"), [blank(ID)]);
    let unmarked = "RESET clio.store_format; UPDATE sync_dead_letter SET detail = detail";
    let error = schema.execute(unmarked).unwrap_err();
    assert!(error.message.contains("a newer Clio release"), "{error:?}");
}

/// A restore of an archive of the earlier release loads its rows and settings
/// into a table that already has the current key.
#[test]
fn postgres_an_open_returns_a_change_under_the_current_key() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let mut twice = change("a", "s-a");
    twice.sync_mutation_id = "twice".into();
    for row in [&change("a", "s-a"), &twice] {
        store.dead_letter_open(row).expect("open");
    }
    drop(store);
    schema
        .execute(&format!(
            "{} {} INSERT INTO sync_dead_letter
               SELECT 'twice', 'a', reason_code, detail, envelope_json, status, first_seen,
                 last_error, updated_at, copy_owner
               FROM sync_dead_letter WHERE sync_mutation_id = 'twice';
             DELETE FROM schema_settings WHERE key = '{}'",
            taken_over("b", ID, "open"),
            taken_over("b", "twice", "open"),
            super::SETTING
        ))
        .expect("restored");

    let store = schema.open();
    for bank in ["a", "b"] {
        assert_eq!(contents(&store, bank), [blank(ID), blank("twice")]);
    }
    assert!(store.dead_letter_ack_skip("b", ID, LATER).expect("ack"));
    let status = store.dead_letter_status("a", ID).expect("status");
    assert_eq!(status, Some(DeadLetterStatus::Open));
}

/// Two banks share one key, and bank `a` has no tombstone of its own. The open
/// clears two changes of `a` that name no subject: one that `b` holds, and one
/// that is back in `a`.
#[test]
fn postgres_an_open_clears_changes_that_name_no_subject() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    schema
        .execute(&on_shared_slot(&["a", "c"], "s-a"))
        .expect("shared key");
    for bank in ["a", "c"] {
        let item = memory_item(bank, &format!("i-{bank}"), "s-a");
        store.create_memory_item(&item, "harness").expect("item");
    }
    store
        .erase_subject(&spec("c", "s-a", "r-1"))
        .expect("erase");
    assert_eq!(store.list_tombstones("a").expect("tombstones").len(), 0);
    for id in ["held", "moved-back"] {
        let mut unnamed = change("a", "s-a");
        unnamed.sync_mutation_id = id.into();
        unnamed.envelope_json = r#"{"bank":"a","entity_kind":"task",
            "content":{"mode":"client_ciphertext","data":"x"}}"#
            .into();
        store.dead_letter_open(&unnamed).expect("open");
    }
    drop(store);
    schema.execute(RELEASED_SCHEMA).expect("released");
    schema
        .execute(&taken_over("b", "held", "open"))
        .expect("taken over");

    let store = schema.open();
    assert_eq!(contents(&store, "a"), [blank("held"), blank("moved-back")]);
    assert_eq!(contents(&store, "b"), [blank("held")]);
}
