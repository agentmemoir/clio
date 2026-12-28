// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that each writer of a sync copy, a conflict, and
//! a push watermark follows the erasures the store records when it writes.
//!
//! ## Owns
//! - One table of those writers, run on both backends before and after an erasure
//! - On Postgres, the same table while an erasure is in flight, and the notes an erasure
//!   waits for
//! - The record ids that stay because the bank stores the record
//!
//! ## Does not own
//! - The writers of sealed records, which refuse an erased subject (`subject_slot_tests`)
//! - Copies sealed under a key slot that moved (`late_copy_tests`)
//!
//! ## Boundary
//!
//! A new writer of a sync copy should normally add a row to the table here.
//!
//! Test-only. Never compiled into production builds.

use super::late_copy_tests::writer_of;
use crate::compliance_store::ComplianceStore;
use crate::continuous::ContinuousStore;
use crate::copy_owner::{CopyOwner, CopyTable, OwnedCopy};
use crate::copy_owner_fixtures::{dead_letter, journal, owned_by};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{memory_item, persona_with_context, spec};
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_persona::write_persona_audit;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::after_waiting;
use crate::push_watermark::{decode_watermark, encode_watermark};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, SlotStore, on_sqlite};
use crate::sync_store::{SyncConflictRow, SyncDeadLetterRow, SyncJournalRow};
use crate::sync_store_rows::WM_ENTITY_SEP;
use crate::test_unique::unique;
use serde_json::{Value, json};

/// The content, and every id a caller can put text in.
const TEXT: &str = "text a caller chose";

/// Where one writer writes: `subject` is the one the erasure takes.
struct At<'a> {
    bank: &'a str,
    subject: &'a str,
    id: String,
}

/// Writes one row as a caller does whose own checks found nothing, and returns what the
/// row then holds.
type Writer<S> = fn(&S, &At<'_>) -> String;

fn journal_row(at: &At<'_>, kind: &str, owner: Option<CopyOwner>) -> SyncJournalRow {
    let named = journal(at.bank, &at.id, kind, owner);
    SyncJournalRow {
        entity_id: if kind == "persona" {
            TEXT.into()
        } else {
            named.entity_id
        },
        content_sealed: Some(TEXT.into()),
        ..named
    }
}

fn letter_row(
    at: &At<'_>,
    kind: &str,
    content: &Value,
    owner: Option<CopyOwner>,
) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        detail: TEXT.into(),
        envelope_json: json!({"entity_kind": kind, "content": content}).to_string(),
        last_error: Some(TEXT.into()),
        ..dead_letter(at.bank, &at.id, kind, owner)
    }
}

fn sealed_content() -> Value {
    json!({"mode": "cipher", "data": TEXT})
}

fn stored_journal(store: &impl EraseStore, at: &At<'_>) -> String {
    let id = format!("{}-{}", at.bank, at.id);
    let row = store.journal_get(at.bank, &id).unwrap().unwrap();
    format!("{:?} {}", row.content_sealed, row.entity_id)
}

fn stored_letter(store: &impl EraseStore, at: &At<'_>) -> String {
    store
        .strings(
            "SELECT envelope_json || detail || COALESCE(last_error, '')
             FROM sync_dead_letter WHERE sync_mutation_id = $1",
            &format!("{}-{}", at.bank, at.id),
        )
        .concat()
}

fn append<S: EraseStore>(store: &S, at: &At<'_>, row: &SyncJournalRow) -> String {
    store.journal_append(row).unwrap();
    stored_journal(store, at)
}

fn open<S: EraseStore>(store: &S, at: &At<'_>, row: &SyncDeadLetterRow) -> String {
    store.dead_letter_open(row).unwrap();
    stored_letter(store, at)
}

fn owned_journal<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    append(
        store,
        at,
        &journal_row(at, "task", Some(owned_by(at.subject))),
    )
}

/// The close of a triple no stored item carries, which a client sealed.
fn unnamed_journal<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let row = journal_row(at, "triple", None);
    store.journal_append_unnamed(&row).unwrap();
    stored_journal(store, at)
}

/// The same close, sealed by this server.
fn server_sealed_journal<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let mut row = journal_row(at, "triple", None);
    row.client_encrypted = false;
    append(store, at, &row)
}

fn persona_journal<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    append(store, at, &journal_row(at, "persona", None))
}

fn owned_letter<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let owner = Some(owned_by(at.subject));
    open(store, at, &letter_row(at, "task", &sealed_content(), owner))
}

/// A readable change that names its subject, in a letter that records no owner.
fn readable_letter<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let content = json!({"mode": "plain", "data": {"subject_id": at.subject, "gist": TEXT}});
    open(store, at, &letter_row(at, "item", &content, None))
}

fn persona_letter<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    open(
        store,
        at,
        &letter_row(at, "persona", &sealed_content(), None),
    )
}

/// An opened change whose owner has no subject.
fn ownerless_letter<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let owner = Some(CopyOwner::default());
    open(store, at, &letter_row(at, "item", &sealed_content(), owner))
}

fn unnamed_letter<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    let row = letter_row(at, "triple", &sealed_content(), None);
    store.dead_letter_open_unnamed(&row).unwrap();
    stored_letter(store, at)
}

/// The letter of a pull that was too large, with the payload of the journal row alone.
fn letter_of_a_journal_row<S: EraseStore>(store: &S, at: &At<'_>) -> String {
    owned_journal(store, at);
    let mut row = letter_row(at, "task", &Value::Null, None);
    row.envelope_json = TEXT.into();
    open(store, at, &row)
}

/// Record on a stored copy without an owner the one a later pass found.
fn record<S: EraseStore>(store: &S, at: &At<'_>, table: CopyTable, unnamed: bool) {
    let owner = if unnamed {
        CopyOwner::default()
    } else {
        owned_by(at.subject)
    };
    let found = OwnedCopy {
        bank_id: at.bank.into(),
        sync_mutation_id: format!("{}-{}", at.bank, at.id),
        owner,
        unnamed,
    };
    store.record_copy_owners(table, &[found]).unwrap();
}

fn recorded_journal<S: EraseStore>(store: &S, at: &At<'_>, unnamed: bool) -> String {
    store
        .journal_append(&journal_row(at, "task", None))
        .unwrap();
    record(store, at, CopyTable::Journal, unnamed);
    stored_journal(store, at)
}

fn recorded_letter<S: EraseStore>(store: &S, at: &At<'_>, unnamed: bool) -> String {
    let row = letter_row(at, "assoc_edge", &sealed_content(), None);
    store.dead_letter_open(&row).unwrap();
    record(store, at, CopyTable::DeadLetter, unnamed);
    stored_letter(store, at)
}

fn conflict<S: EraseStore>(store: &S, at: &At<'_>, kind: &str, entity: &str) -> String {
    let loser = format!("{}-{}", at.bank, at.id);
    store
        .conflict_insert(&SyncConflictRow {
            bank_id: at.bank.into(),
            entity_kind: kind.into(),
            entity_id: entity.into(),
            winner_mutation_id: format!("local:{entity}"),
            loser_mutation_id: loser.clone(),
            winner_transaction_time: LATER.into(),
            loser_transaction_time: LATER.into(),
            winner_device_id: "dev-1".into(),
            loser_device_id: "dev-2".into(),
            created_at: LATER.into(),
        })
        .unwrap();
    let stored = store.conflict_list(at.bank, 100).unwrap();
    let row = stored
        .iter()
        .find(|row| row.loser_mutation_id == loser)
        .unwrap();
    format!("{} {}", row.entity_id, row.winner_mutation_id)
}

/// The id of an explicit edge, which ends with its relationship.
fn edge_id(bank: &str) -> String {
    ["expl", bank, "low", "high", TEXT].join("\u{1f}")
}

fn watermark<S: EraseStore>(store: &S, at: &At<'_>, kind: &str, entity: &str) -> String {
    let label = format!("push_wm:{kind}");
    let token = encode_watermark(at.bank, &format!("{LATER}{WM_ENTITY_SEP}{entity}"));
    store.cursor_set(at.bank, &label, &token).unwrap();
    let kept = store.cursor_get(at.bank, &label).unwrap().unwrap();
    let body = decode_watermark(at.bank, &kept).unwrap();
    assert!(body.starts_with(LATER), "the stamp stays: {body}");
    body
}

fn writers<S: EraseStore>() -> [(&'static str, Writer<S>); 19] {
    [
        ("owned journal row", owned_journal),
        ("unnamed journal row", unnamed_journal),
        ("server-sealed journal row", server_sealed_journal),
        ("persona journal row", persona_journal),
        ("owned letter", owned_letter),
        ("readable letter", readable_letter),
        ("persona letter", persona_letter),
        ("ownerless letter", ownerless_letter),
        ("unnamed letter", unnamed_letter),
        ("letter of a journal row", letter_of_a_journal_row),
        ("owner of a journal row", |s, at| {
            recorded_journal(s, at, false)
        }),
        ("no owner of a journal row", |s, at| {
            recorded_journal(s, at, true)
        }),
        ("owner of a letter", |s, at| recorded_letter(s, at, false)),
        ("no owner of a letter", |s, at| recorded_letter(s, at, true)),
        ("persona conflict", |s, at| conflict(s, at, "persona", TEXT)),
        ("task conflict", |s, at| conflict(s, at, "task", TEXT)),
        ("failure conflict", |s, at| conflict(s, at, "failure", TEXT)),
        ("edge conflict", |s, at| {
            conflict(s, at, "assoc_edge", &edge_id(at.bank))
        }),
        ("push watermark", |s, at| watermark(s, at, "item", TEXT)),
    ]
}

/// Every writer keeps its text while the store records no erasure, and none after one.
fn each_writer_follows_an_erasure(store: &impl EraseStore) {
    let (bank, subject) = (unique("bank"), unique("subject"));
    let item = memory_item(&bank, &unique("item"), &subject);
    store.create_memory_item(&item, "agent").unwrap();
    store
        .put_stable_entry(&persona_with_context(&bank), "agent")
        .unwrap();
    let run = |phase: &str, keeps: bool| {
        for (nth, (name, write)) in writers().into_iter().enumerate() {
            let (bank, subject) = (bank.as_str(), subject.as_str());
            let id = format!("{phase}-{nth}");
            let held = write(store, &At { bank, subject, id });
            assert_eq!(held.contains(TEXT), keeps, "{name} {phase}: {held}");
        }
    };
    run("before", true);
    store
        .erase_subject(&spec(&bank, &subject, "request"))
        .unwrap();
    run("after", false);
}

#[test]
fn sqlite_each_writer_follows_an_erasure() {
    on_sqlite(|open| each_writer_follows_an_erasure(&open()));
}

#[test]
fn postgres_each_writer_follows_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    each_writer_follows_an_erasure(&schema.open());
}

/// Each writer waits for an erasure in flight and then finds what it recorded.
#[test]
fn postgres_each_writer_waits_for_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let mut other = writer_of(&schema);
    for (nth, (name, write)) in writers().into_iter().enumerate() {
        let mut tx = other.transaction().unwrap();
        lock_subject_write_tx(&mut tx, "erased").unwrap();
        super::await_unnamed_copies(&mut tx).unwrap();
        tx.batch_execute(
            "INSERT INTO subject_keys (subject_id, dek_ref, status, shredded_at, created_at)
               VALUES ('erased', 'ref', 'shredded', 't', 't');
             INSERT INTO persona_erase_tombstones (bank_id, erased_at) VALUES ('b', 't');",
        )
        .unwrap();
        let at = At {
            bank: "b",
            subject: "erased",
            id: format!("flight-{nth}"),
        };
        let held = after_waiting(tx, || write(&store, &at));
        assert!(!held.contains(TEXT), "{name}: {held}");
        other
            .batch_execute("DELETE FROM subject_keys; DELETE FROM persona_erase_tombstones;")
            .unwrap();
    }
}

/// The id of a stored record holds nothing an erasure destroyed.
fn a_stored_edge_keeps_its_id(store: &impl EraseStore) {
    let (bank, subject) = (unique("bank"), unique("subject"));
    for (id, owner) in [
        ("gone", subject.as_str()),
        ("low", "kept"),
        ("high", "kept"),
    ] {
        let item = memory_item(&bank, &format!("{bank}-{id}"), owner);
        store.create_memory_item(&item, "agent").unwrap();
    }
    store
        .erase_subject(&spec(&bank, &subject, "request"))
        .unwrap();
    let id = edge_id(&bank);
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: id.clone(),
            bank_id: bank.clone(),
            source_id: format!("{bank}-low"),
            target_id: format!("{bank}-high"),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(TEXT.into()),
            weight: 0.5,
            last_updated_at: LATER.into(),
        })
        .unwrap();
    let at = At {
        bank: &bank,
        subject: &subject,
        id: "stored".into(),
    };
    assert_eq!(
        conflict(store, &at, "assoc_edge", &id),
        format!("{id} local:{id}")
    );
    let body = watermark(store, &at, "assoc_edge", &id);
    assert_eq!(body, format!("{LATER}{WM_ENTITY_SEP}{id}"));
}

#[test]
fn sqlite_a_stored_edge_keeps_its_id() {
    on_sqlite(|open| a_stored_edge_keeps_its_id(&open()));
}

#[test]
fn postgres_a_stored_edge_keeps_its_id() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    a_stored_edge_keeps_its_id(&schema.open());
}

/// The reason of a persona import stands beside the entry, under the lock of its bank. An
/// erasure waits for that lock before it reads the notes.
#[test]
fn postgres_an_erasure_finds_the_reason_of_a_persona_write_in_flight() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let item = memory_item("b", "item", "erased");
    store.create_memory_item(&item, "agent").unwrap();
    let mut other = writer_of(&schema);
    let mut tx = other.transaction().unwrap();
    let bank_lock = "SELECT pg_advisory_xact_lock(hashtext('persona-erase:b'))";
    tx.execute(bank_lock, &[]).unwrap();
    let (operation, handle) = ("persona_import_force", "persona-stable:key");
    let detail = json!({"reason": TEXT}).to_string();
    write_persona_audit(&mut tx, "b", operation, handle, "key", "agent", &detail).unwrap();

    after_waiting(tx, || store.erase_subject(&spec("b", "erased", "request"))).unwrap();

    let details = "SELECT detail_json FROM audit_events WHERE operation = $1";
    assert_eq!(
        store.strings(details, operation),
        [r#"{"reason": "[erased]"}"#]
    );
}

/// The reason of an observation names no subject, so its write and an erasure take turns.
#[test]
fn postgres_the_reason_of_an_observation_waits_for_an_erasure() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    schema
        .execute(
            "INSERT INTO attribute_schemas (bank_id, attr_key, attr_class, created_at)
             VALUES ('b', 'key', 'continuous', 't')",
        )
        .unwrap();
    let mut other = writer_of(&schema);
    let mut tx = other.transaction().unwrap();
    super::await_unnamed_copies(&mut tx).unwrap();
    after_waiting(tx, || {
        store.observe_continuous_with_reason("b", "key", 0.5, LATER, "agent", Some(TEXT))
    })
    .unwrap();
}
