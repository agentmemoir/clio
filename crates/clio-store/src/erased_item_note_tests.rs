// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what a note about an already erased item keeps, on SQLite
//! and Postgres.
//!
//! ## Owns
//! - The audit row, flag, hygiene-log row, and discard of such an item
//! - The refusal of a link to such an item, and the audit row of a link that is gone
//! - The lock order of these writes on Postgres
//!
//! ## Does not own
//! - The refusal of a reviewer attestation (`clio-compliance`)
//!
//! ## Boundary
//!
//! A new write that stores a note about an item should normally add it here.
//!
//! Test-only. Never compiled into production builds.

use super::detail_without_notes;
use crate::assoc::explicit_id;
use crate::compliance_store::ComplianceStore;
use crate::erase_notes_fixtures::annotate;
use crate::erase_test_support::{memory_item, purged_derivative, spec};
use crate::hygiene_store::{HygieneLogEntry, HygieneStore};
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, on_sqlite};
use crate::test_unique::unique;
use crate::{AssocEdgeRecord, AssocKind, BatchStore, BatchWrite};
use clio_types::ErrorCode;
use serde_json::json;

const AUDIT: &str = "SELECT detail_json FROM audit_events WHERE item_id = $1";

/// Every text the store holds about one item, one row each.
const NOTES: &str = "SELECT detail_json FROM audit_events WHERE item_id = $1
    UNION ALL SELECT detail_json FROM hygiene_audit_logs WHERE item_id = $1
    UNION ALL SELECT COALESCE(discard_reason, '') FROM items WHERE id = $1
    UNION ALL SELECT COALESCE(hygiene_flag, '') FROM items WHERE id = $1";

/// An item of an erased subject, and one the erasure of its source purged. Each
/// action on them is recorded without its text, and on another item with it.
fn a_later_note_keeps_no_text<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore + HygieneStore,
{
    let store = open();
    let (bank, subject, text) = (unique("b-note"), unique("s-note"), unique("a note"));
    let [erased, stored] = ["erased", "stored"].map(unique);
    for (id, subject) in [(&erased, &subject), (&stored, &unique("s-stored"))] {
        let item = memory_item(&bank, id, subject);
        store.create_memory_item(&item, "agent").unwrap();
    }
    let purged = purged_derivative(&store, &bank).id;
    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();

    for (id, keeps_text) in [(&erased, false), (&purged, false), (&stored, true)] {
        let before = store.strings(AUDIT, id).len();
        annotate(&store, &bank, id, &text);
        let rows = store.strings(NOTES, id);
        let holds = rows.iter().any(|row| row.contains(&text));
        assert_eq!(holds, keeps_text, "{id}: {rows:?}");
        let after = store.strings(AUDIT, id).len();
        assert!(after > before, "{id}: the action leaves its audit row");
    }
}

#[test]
fn a_note_about_an_erased_item_keeps_no_text() {
    on_sqlite(|open| a_later_note_keeps_no_text(open));
}

#[test]
fn postgres_a_note_about_an_erased_item_keeps_no_text() {
    on_postgres(|open| a_later_note_keeps_no_text(open));
}

/// A link holds the text of its relationship, so one with an item whose content an
/// erasure purged is refused, at either end.
fn a_link_to_a_purged_item_is_refused<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore,
{
    let store = open();
    let bank = unique("b-link");
    let ends = ["one", "two"].map(|name| {
        let item = memory_item(&bank, &unique(name), &unique("s-link"));
        store.create_memory_item(&item, "agent").unwrap();
        item.id
    });
    let purged = purged_derivative(&store, &bank).id;
    let link = |source: &str, target: &str| {
        store.put_assoc_edge(&AssocEdgeRecord {
            id: unique("edge"),
            bank_id: bank.clone(),
            source_id: source.into(),
            target_id: target.into(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some("a text".into()),
            weight: 0.5,
            last_updated_at: "2026-01-02T00:00:00Z".into(),
        })
    };
    link(&ends[0], &ends[1]).expect("two stored items");
    for (source, target) in [(&purged, &ends[0]), (&ends[0], &purged)] {
        let refused = link(source, target).expect_err("a purged end");
        assert_eq!(refused.code, ErrorCode::ErasedSubject);
    }
}

#[test]
fn a_link_to_an_item_an_erasure_purged_is_refused() {
    on_sqlite(|open| a_link_to_a_purged_item_is_refused(open));
}

#[test]
fn postgres_a_link_to_an_item_an_erasure_purged_is_refused() {
    on_postgres(|open| a_link_to_a_purged_item_is_refused(open));
}

/// Two items of the bank with a link between them, by its id.
fn linked<S: SlotStore>(store: &S, bank: &str, subject: &str, text: &str) -> String {
    let ends = [subject, "s-stays"].map(|subject| {
        let item = memory_item(bank, &unique("end"), subject);
        store.create_memory_item(&item, "agent").unwrap();
        item.id
    });
    let id = explicit_id(bank, &ends[0], &ends[1], text);
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: id.clone(),
            bank_id: bank.into(),
            source_id: ends[0].clone(),
            target_id: ends[1].clone(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some(text.into()),
            weight: 0.5,
            last_updated_at: "2026-01-02T00:00:00Z".into(),
        })
        .unwrap();
    id
}

fn audit_link(store: &impl SlotStore, bank: &str, id: &str, text: &str) {
    let detail = json!({"edge_id": id, "relationship": text, "weight": 0.5});
    store
        .record_assoc_audit(bank, "graph_link", Some(id), "agent", &detail)
        .unwrap();
}

/// The audit rows about the links of `bank`, oldest first.
fn link_audits(store: &impl SlotStore, bank: &str) -> Vec<String> {
    let rows = "SELECT item_id || ' ' || detail_json FROM audit_events
                WHERE bank_id = $1 AND operation = 'graph_link' ORDER BY created_at, id";
    store.strings(rows, bank)
}

/// The audit row of a link is written after the link. When an erasure removed the
/// link in between, the row stays without its text.
fn an_audit_of_a_removed_link_keeps_no_text<S>(open: &dyn Fn() -> S)
where
    S: SlotStore + ComplianceStore,
{
    let store = open();
    let (bank, subject, text) = (unique("b-link"), unique("s-link"), unique("a text"));
    let removed = linked(&store, &bank, &subject, &text);
    let stored = linked(&store, &bank, &unique("s-other"), &text);
    store
        .erase_subject(&spec(&bank, &subject, &unique("request")))
        .unwrap();

    audit_link(&store, &bank, &removed, &text);
    let rows = link_audits(&store, &bank);
    assert_eq!(rows.len(), 1, "the row itself is written");
    assert!(!rows[0].contains(&text), "{rows:?}");
    assert!(rows[0].contains("[erased]"), "{rows:?}");

    audit_link(&store, &bank, &stored, &text);
    let rows = link_audits(&store, &bank);
    assert_eq!(rows.iter().filter(|row| row.contains(&text)).count(), 1);
}

#[test]
fn an_audit_of_a_link_an_erasure_removed_keeps_no_text() {
    on_sqlite(|open| an_audit_of_a_removed_link_keeps_no_text(open));
}

#[test]
fn postgres_an_audit_of_a_link_an_erasure_removed_keeps_no_text() {
    on_postgres(|open| an_audit_of_a_removed_link_keeps_no_text(open));
}

/// The audit row waits for an erasure that has removed the link and not committed.
#[test]
fn postgres_an_audit_of_a_link_waits_for_its_removal() {
    on_postgres(|open| {
        let store = open();
        let (bank, text) = (unique("b-link"), unique("a text"));
        let id = linked(&store, &bank, &unique("s-link"), &text);
        let mut other = connect();
        let mut tx = other.transaction().unwrap();
        let holder = session_of(&mut tx);
        tx.execute("DELETE FROM assoc_edges WHERE id = $1", &[&id])
            .unwrap();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| audit_link(&store, &bank, &id, &text));
            assert!(is_waited_for(holder, || writer.is_finished()));
            tx.commit().unwrap();
            writer.join().expect("the row is written");
        });
        let rows = link_audits(&store, &bank);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].contains(&text), "{rows:?}");
    });
}

/// An item that stores no subject is not erased, so a note about it keeps its text,
/// alone and in a batch.
fn a_note_about_an_item_without_a_subject_keeps_its_text<S: SlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let (bank, id, text) = (unique("b-none"), unique("none"), unique("a note"));
    let item = memory_item(&bank, &id, &unique("s-none"));
    store.create_memory_item(&item, "agent").unwrap();
    store.sql(&format!(
        "UPDATE items SET subject_id = NULL WHERE id = '{id}'"
    ));
    let detail = json!({"note": text});
    store
        .record_audit_event(&bank, "alone", Some(&id), "agent", &detail)
        .unwrap();
    store
        .apply_batch(&[BatchWrite::AuditEvent {
            bank_id: bank.clone(),
            operation: "batched".into(),
            item_id: Some(id.clone()),
            actor: "agent".into(),
            detail,
        }])
        .unwrap();
    let kept = store.strings(AUDIT, &id);
    assert_eq!(kept.iter().filter(|row| row.contains(&text)).count(), 2);
}

#[test]
fn a_note_about_an_item_with_no_subject_keeps_its_text() {
    on_sqlite(|open| a_note_about_an_item_without_a_subject_keeps_its_text(open));
}

#[test]
fn postgres_a_note_about_an_item_with_no_subject_keeps_its_text() {
    on_postgres(|open| a_note_about_an_item_without_a_subject_keeps_its_text(open));
}

/// Run `write` while another session holds the write lock of the first subject, as
/// an erasure does. The write waits for it, and the other session still gets the
/// lock of every other subject and the row of every item.
fn waits_without_a_row(items: &[(String, String)], write: impl FnOnce() + Send) {
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    lock_subject_write_tx(&mut tx, &items[0].1).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(write);
        assert!(is_waited_for(holder, || writer.is_finished()));
        tx.batch_execute("SET LOCAL lock_timeout = '5s'").unwrap();
        for (_, subject) in items {
            lock_subject_write_tx(&mut tx, subject).expect("a free subject lock");
        }
        for (id, _) in items {
            tx.execute(
                "UPDATE items SET updated_at = updated_at WHERE id = $1",
                &[id],
            )
            .expect("a free item row");
        }
        tx.commit().unwrap();
        writer.join().expect("the write succeeds");
    });
}

fn stored_items(store: &PostgresStore, bank: &str) -> [(String, String); 2] {
    ["s-1", "s-2"].map(|name| {
        let (id, subject) = (unique("lock-item"), unique(name));
        let item = memory_item(bank, &id, &subject);
        crate::store::Store::create_memory_item(store, &item, "agent").unwrap();
        (id, subject)
    })
}

#[test]
fn postgres_a_note_takes_the_subject_lock_before_the_item_row() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-lock");
        let items = stored_items(&store, &bank);
        let (id, detail) = (&items[0].0, json!({"note": "text"}));
        waits_without_a_row(&items, || {
            crate::store::Store::record_audit_event(
                &store,
                &bank,
                "validate_discard",
                Some(id),
                "agent",
                &detail,
            )
            .unwrap();
        });
        waits_without_a_row(&items, || {
            store
                .set_hygiene_flag(&bank, id, Some("text"), "agent", "2026-01-02T00:00:00Z")
                .unwrap();
        });
        waits_without_a_row(&items, || {
            store
                .insert_hygiene_log(&HygieneLogEntry {
                    id: unique("hlg"),
                    bank_id: bank.clone(),
                    item_id: id.clone(),
                    noise_score: None,
                    action: "discard".into(),
                    actor: "agent".into(),
                    confirmed: true,
                    dry_run: false,
                    detail: detail.clone(),
                    created_at: "2026-01-02T00:00:00Z".into(),
                })
                .unwrap();
        });
    });
}

/// The notes of one batch name their items in another order than the locks have.
#[test]
fn postgres_a_batch_of_notes_takes_every_subject_lock_first() {
    on_postgres(|open| {
        let store = open();
        let bank = unique("b-lock");
        let items = stored_items(&store, &bank);
        let notes: Vec<BatchWrite> = items
            .iter()
            .rev()
            .map(|(id, _)| BatchWrite::AuditEvent {
                bank_id: bank.clone(),
                operation: "batch_test".into(),
                item_id: Some(id.clone()),
                actor: "agent".into(),
                detail: json!({"note": "text"}),
            })
            .collect();
        waits_without_a_row(&items, || store.apply_batch(&notes).unwrap());
    });
}

#[test]
fn a_detail_loses_its_text_and_keeps_the_rest() {
    assert_eq!(
        detail_without_notes(&json!({"note": "text", "action": "attest"})),
        json!({"note": "[erased]", "action": "attest"})
    );
}
