// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres sync-copy purge directly: a journal row that
//! names an erased record and an owned dead letter in any bank get the erased
//! marker; another subject's copies stay. A purge of one bank leaves every other.
//!
//! ## Owns
//! - Postgres coverage for `triple_purge::purge_sync_copies` and
//!   `triple_purge::owned_copy_banks`
//!
//! ## Does not own
//! - The SQLite twin and the shared fixtures (`erase_test_support`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. The purge reaches the dead
//! letters of every bank, so the test counts its rows in a private schema.

use super::{owned_copy_banks, purge_sync_copies};
use crate::compliance_store::EraseRow;
use crate::copy_owner_fixtures::{journal, owned_by};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_sync_copies::{CopyBanks, KIND_ITEM, SyncErasure};
use crate::erase_test_support::{seed, unique};
use crate::migrate::IntoAmError;
use crate::pg_lock::lock_pg_test;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres_erase::derived_purge::purge_bank;
use crate::postgres_erase::note_purge::note_purge_tests::tables_holding;
use crate::postgres_erase::note_purge::purge_notes;
use crate::push_watermark::{decode_watermark, encode_watermark};
use crate::store::Store;
use crate::sync_store::{DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow, SyncStore};
use crate::sync_store_rows::WM_ENTITY_SEP;
use std::collections::BTreeSet;

fn dead_letter(bank: &str, mutation: &str, subject: &str) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: mutation.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "never applied".into(),
        envelope_json: serde_json::json!({
            "entity_kind": "item",
            "entity_id": "refused",
            "content": {"mode": "plain", "data": {"subject_id": subject, "gist": "secret"}},
        })
        .to_string(),
        status: DeadLetterStatus::Open,
        first_seen: "2026-06-02T00:00:00Z".into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    }
}

#[test]
fn postgres_sync_copy_purge_blanks_named_and_owned_copies_only() {
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let bank = unique("pg-copy-bank");
    let other_bank = unique("pg-copy-other");
    let subject = unique("pg-copy-subj");
    let item = unique("pg-copy-item");
    let mutation = unique("pg-copy-m");
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: mutation.clone(),
            bank_id: bank.clone(),
            entity_kind: "item".into(),
            entity_id: item.clone(),
            op: "upsert".into(),
            transaction_time: "2026-06-02T00:00:00Z".into(),
            device_id: "dev-1".into(),
            content_hash: "hash".into(),
            content_sealed: Some("sealed-secret".into()),
            client_encrypted: true,
            admission_receipt: None,
            created_at: "2026-06-02T00:00:00Z".into(),
            copy_owner: None,
        })
        .expect("journal");
    let owned = unique("pg-copy-owned");
    let kept = unique("pg-copy-kept");
    store
        .dead_letter_open(&dead_letter(&other_bank, &owned, &subject))
        .expect("owned");
    store
        .dead_letter_open(&dead_letter(&other_bank, &kept, "someone-else"))
        .expect("kept");
    let mut erasure = SyncErasure::new(&subject);
    erasure.add(&bank, KIND_ITEM, [item.clone()]);

    let purged = store
        .with_client(|client| {
            let mut tx = client.transaction().am("tx")?;
            let purged = purge_sync_copies(&mut tx, &erasure)?;
            tx.commit().am("commit")?;
            Ok(purged)
        })
        .expect("purge");

    assert_eq!(purged, 2, "one journal row and one dead letter");
    let row = store
        .journal_get(&bank, &mutation)
        .expect("get")
        .expect("row");
    assert_eq!(
        row.content_sealed.as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
    assert!(
        !row.client_encrypted,
        "a blanked row no longer claims client ciphertext"
    );
    let envelopes = store
        .dead_letter_list(&other_bank, DeadLetterStatus::Open, 10)
        .expect("list");
    let find = |id: &str| {
        envelopes
            .iter()
            .find(|r| r.sync_mutation_id == id)
            .expect("row")
            .envelope_json
            .clone()
    };
    assert_eq!(find(&owned), crate::ERASED_SYNC_PAYLOAD);
    assert!(find(&kept).contains("secret"));
}

/// A record can take a task id between the step that deletes an erased item's task records
/// and the steps that match copies by that id. Its journal row, dead letter and audit note
/// stay, and those of an id that no record carries go.
#[test]
fn postgres_a_task_id_a_record_takes_during_an_erasure_names_no_copy() {
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let (store, writer) = (schema.open(), schema.open());
    writer
        .test_execute("SET lock_timeout = '10s'")
        .expect("timeout");
    let bank = unique("pg-task-bank");
    let (gone, _) = seed(&store, &bank, "subject");
    let (holder, _) = seed(&writer, &bank, "holder");
    let record = |id: &str, item: &str, task: &str, version: i32| {
        let row = format!(
            "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
               status, definition_cipher, steps_cipher, admission_score, created_at)
             VALUES ('{id}', '{bank}', '{item}', '{task}', 'holder', {version}, 'open', 'c',
               'c', 0.5, 't0')"
        );
        writer.test_execute(&row).expect("record");
    };
    let tasks = [("entity-taken", "mark-taken"), ("entity-free", "mark-free")];
    for (task, _) in tasks {
        record(task, &gone, task, 1);
    }

    store
        .with_client(|client| {
            let mut tx = client.transaction().am("tx")?;
            let mut erasure = SyncErasure::new("subject");
            let item = EraseRow {
                item_id: gone.clone(),
                category: None,
            };
            purge_bank(&mut tx, &bank, &[item], &mut erasure)?;
            // Another connection commits a record under one id, and copies under both.
            record("later", &holder, "entity-taken", 2);
            for (task, mark) in tasks {
                let mut copy = journal(&bank, task, "task", None);
                copy.entity_id = task.into();
                copy.content_sealed = Some(mark.into());
                writer.journal_append(&copy).expect("journal");
                let mut letter = dead_letter(&bank, &format!("letter-{task}"), "holder");
                letter.envelope_json = serde_json::json!({
                    "entity_kind": "task",
                    "entity_id": task,
                    "content": {"mode": "plain",
                                "data": {"item": {"subject_id": "holder"}, "gist": mark}},
                })
                .to_string();
                writer.dead_letter_open(&letter).expect("letter");
                let detail = serde_json::json!({"task_id": task, "note": mark});
                writer
                    .record_audit_event(&bank, "task_upsert", Some(&holder), "agent", &detail)
                    .expect("note");
            }
            purge_sync_copies(&mut tx, &erasure)?;
            purge_notes(&mut tx, &erasure, &bank)?;
            tx.commit().am("commit")
        })
        .expect("purge");

    let held = ["audit_events", "sync_dead_letter", "sync_mutations"];
    assert_eq!(
        tasks.map(|(_, mark)| tables_holding(&store, mark)),
        [held.map(str::to_owned).to_vec(), Vec::new()]
    );
}

/// The purge reaches the bank it is given alone: the copy whose owner is the subject,
/// the copy whose owner does not parse, and the entity id in the push watermark.
#[test]
fn postgres_the_purge_takes_owned_copies_and_the_watermark_id_of_its_bank_alone() {
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let [bank, other] = ["pg-copy-purged", "pg-copy-kept"].map(unique);
    let stamp = |entity: &str| format!("t0{WM_ENTITY_SEP}{entity}");
    for bank in [&bank, &other] {
        for id in ["owned", "unreadable"] {
            let copy = journal(bank, id, "task", Some(owned_by("subject")));
            store.journal_append(&copy).expect("journal");
        }
        let unreadable = format!(
            "UPDATE sync_mutations SET copy_owner = 'not an owner'
             WHERE sync_mutation_id = '{bank}-unreadable'"
        );
        store.test_execute(&unreadable).expect("owner");
        let token = encode_watermark(bank, &stamp("entity"));
        store
            .cursor_set(bank, "push_wm:task", &token)
            .expect("cursor");
    }
    let mut erasure = SyncErasure::new("subject");
    erasure.banks = CopyBanks::Only(bank.clone());

    let purged = store
        .with_client(|client| {
            let mut tx = client.transaction().am("tx")?;
            let purged = purge_sync_copies(&mut tx, &erasure)?;
            tx.commit().am("commit")?;
            Ok(purged)
        })
        .expect("purge");

    assert_eq!(purged, 2);
    for (bank, gone, entity) in [(&bank, true, ""), (&other, false, "entity")] {
        for id in ["owned", "unreadable"] {
            let id = format!("{bank}-{id}");
            let row = store.journal_get(bank, &id).expect("get").expect("row");
            let emptied = row.content_sealed.as_deref() == Some(crate::ERASED_SYNC_PAYLOAD);
            assert_eq!(emptied, gone, "{id}");
        }
        let token = store.cursor_get(bank, "push_wm:task").expect("cursor");
        let named = decode_watermark(bank, &token.expect("token")).expect("watermark");
        assert_eq!(named, stamp(entity));
    }
}

/// An owned journal row and a dead letter that names the subject make a bank one with a
/// copy of the subject. A copy another subject owns does not.
#[test]
fn postgres_the_banks_with_a_copy_of_the_subject_are_named() {
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let [owned, refused, other] = ["pg-held", "pg-refused", "pg-other"].map(unique);
    for (bank, subject) in [(&owned, "subject"), (&other, "someone-else")] {
        let copy = journal(bank, "copy", "task", Some(owned_by(subject)));
        store.journal_append(&copy).expect("journal");
    }
    let letter = dead_letter(&refused, &unique("pg-letter"), "subject");
    store.dead_letter_open(&letter).expect("letter");

    let banks = store
        .with_client(|client| {
            owned_copy_banks(client, store.kms().as_ref(), &CopyBanks::All, "subject")
        })
        .expect("banks");

    assert_eq!(banks, BTreeSet::from([owned, refused]));
}
