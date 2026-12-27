// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a write which finds its subject
//! lock in a stored item or belief holds that lock before it locks the row, also
//! when the row gets another subject while the write waits.
//!
//! ## Owns
//! - The two-session case of each such write
//! - The end of a lock attempt whose subjects never stop changing
//!
//! ## Does not own
//! - The discard cases (`postgres_distilled_cascade_tests`)
//! - What the writes store (their own tests)
//! - The wait probe (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! A new write that locks the subject a stored row names should normally add a
//! case here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::{BatchStore, BatchWrite};
use crate::belief_store::BeliefStore;
use crate::distilled_unit::DistilledUnitRecord;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit_store::DistilledUnitStore;
use crate::index_store::IndexStore;
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::lock_subject_set_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, belief, semantic};
use crate::test_unique::unique;
use clio_types::{AmError, ConfidenceEntry, ErrorCode, SourceType};
use serde_json::json;
use std::collections::BTreeSet;

/// A unit item and a belief whose subject the writes read, and the subject they
/// can move to.
struct Target {
    bank: String,
    /// Sorts before `old`, so the holder of its lock goes on to `old` and the row.
    new: String,
    old: String,
    source_id: String,
    unit_id: String,
    unit: DistilledUnitRecord,
    belief_id: String,
}

fn target(store: &PostgresStore) -> Target {
    let bank = unique("b-move");
    let (new, old) = (unique("s0-new"), unique("s1-old"));
    let source = semantic(&bank, &unique("s2-source"), "source");
    store.create_memory_item(&source, "agent").unwrap();
    let unit_id = format!("hub-distill:{bank}:claims");
    let item = hub_item(&bank, &unit_id, &old, "claims", &[&source.id]);
    let unit = record(&bank, &unit_id, "claims", std::slice::from_ref(&source.id));
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    let held = belief(&bank, &old, "belief");
    store.create_belief(&held, "agent").unwrap();
    Target {
        bank,
        new,
        old,
        source_id: source.id,
        unit_id,
        unit,
        belief_id: held.id,
    }
}

type Write = fn(&PostgresStore, &Target) -> Result<(), AmError>;

/// The table whose row a write reads: `items` for the unit item, or `beliefs`.
const ITEM: &str = "items";
const BELIEF: &str = "beliefs";

const WRITES: [(&str, &str, Write); 8] = [
    ("unit update", ITEM, |store, t| {
        store.update_distilled_unit(&t.unit, "agent")
    }),
    ("audit event", ITEM, |store, t| {
        store.record_audit_event(&t.bank, "validate", Some(&t.unit_id), "agent", &json!({}))
    }),
    ("lexical document", ITEM, |store, t| {
        store.put_lexical_doc(&t.bank, &t.unit_id, "text")
    }),
    ("association edge", ITEM, |store, t| {
        store.put_assoc_edge(&AssocEdgeRecord {
            id: unique("edge"),
            bank_id: t.bank.clone(),
            source_id: t.unit_id.clone(),
            target_id: t.source_id.clone(),
            assoc_kind: AssocKind::Explicit,
            relationship: Some("cites".into()),
            weight: 0.5,
            last_updated_at: LATER.into(),
        })
    }),
    ("batch", ITEM, |store, t| {
        store.apply_batch(&[BatchWrite::AuditEvent {
            bank_id: t.bank.clone(),
            operation: "validate".into(),
            item_id: Some(t.unit_id.clone()),
            actor: "agent".into(),
            detail: json!({}),
        }])
    }),
    ("unit citing the item", ITEM, |store, t| {
        let id = format!("hub-distill:{}:citing", t.bank);
        let item = hub_item(&t.bank, &id, &unique("s2-citing"), "citing", &[&t.unit_id]);
        let unit = record(&t.bank, &id, "citing", std::slice::from_ref(&t.unit_id));
        store.commit_distilled_unit(&item, &unit, "agent")
    }),
    ("belief confidence", BELIEF, |store, t| {
        let entry = ConfidenceEntry::new(LATER, 0.6, "turn", SourceType::AgentInferred)?;
        store.append_confidence(&t.bank, &t.belief_id, &entry, "agent")
    }),
    ("belief context", BELIEF, |store, t| {
        store.correct_belief_context(&t.bank, &t.belief_id, "new context", "wrong", "agent")
    }),
];

/// Run `write` while another session holds the lock of the item's subject. With
/// `moves`, that session gives the item another subject, whose lock a third one
/// holds. Then the session that holds the last lock goes on to the row. Returns
/// whether `write` waited for each lock, and what it returned.
fn run_behind_the_lock(
    store: &PostgresStore,
    table: &str,
    write: Write,
    moves: bool,
) -> (bool, Result<(), AmError>) {
    let t = target(store);
    let row_id = if table == ITEM {
        &t.unit_id
    } else {
        &t.belief_id
    };
    let give = format!("UPDATE {table} SET subject_id = $1 WHERE id = $2");
    let touch = format!("UPDATE {table} SET updated_at = $1 WHERE id = $2");
    let mut first = connect();
    let mut old_held = first.transaction().unwrap();
    let old_holder = session_of(&mut old_held);
    lock_subject_write_tx(&mut old_held, &t.old).unwrap();
    let mut second = connect();
    // A deadlock ends the write under test, not this session.
    second.batch_execute("SET deadlock_timeout = '1h'").unwrap();
    let mut new_held = second.transaction().unwrap();
    let new_holder = session_of(&mut new_held);
    lock_subject_write_tx(&mut new_held, &t.new).unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| write(store, &t));
        let mut waited = is_waited_for(old_holder, || writer.is_finished());
        let mut last = if moves {
            old_held.execute(&give, &[&t.new, row_id]).unwrap();
            old_held.commit().unwrap();
            waited &= is_waited_for(new_holder, || writer.is_finished());
            lock_subject_write_tx(&mut new_held, &t.old).unwrap();
            new_held
        } else {
            old_held
        };
        let went_on = last
            .execute(&touch, &[&LATER, row_id])
            .and_then(|_| last.commit());
        let outcome = writer.join().unwrap();
        went_on.unwrap();
        (waited, outcome)
    })
}

/// The writes that did not wait, or did not end well.
fn failures(moves: bool) -> Vec<String> {
    let (_guard, store) = pg_store();
    WRITES
        .iter()
        .filter_map(|(name, table, write)| {
            let (waited, outcome) = run_behind_the_lock(&store, table, *write, moves);
            (!waited || outcome.is_err()).then(|| format!("{name}: waited={waited}, {outcome:?}"))
        })
        .collect()
}

/// An erasure holds the subject lock while it goes on to the rows.
#[test]
fn a_write_takes_the_subject_lock_before_it_locks_the_row() {
    assert_eq!(failures(false), Vec::<String>::new());
}

/// A forced import can give an item another subject while a write waits.
#[test]
fn a_write_locks_the_subject_its_item_moved_to() {
    assert_eq!(failures(true), Vec::<String>::new());
}

/// An item update locks the subject it was given before it reads the row, so it
/// finds that the item moved and refuses it.
#[test]
fn an_item_update_refuses_an_item_that_moved_while_it_waited() {
    let (_guard, store) = pg_store();
    let update: Write = |store, t| {
        let item = store.get_memory_item(&t.bank, &t.unit_id)?.unwrap();
        store.update_memory_item(&item, "agent")
    };
    let (_, outcome) = run_behind_the_lock(&store, ITEM, update, true);
    assert_eq!(outcome.unwrap_err().code, ErrorCode::InvalidArgument);
}

#[test]
fn subjects_that_keep_changing_end_in_a_retry_error_with_no_lock_left() {
    let (_guard, _store) = pg_store();
    let mut client = connect();
    let mut tx = client.transaction().unwrap();
    let err =
        lock_subject_set_tx(&mut tx, |_| Ok(BTreeSet::from([unique("s-changing")]))).unwrap_err();
    assert_eq!(err.code, ErrorCode::StorageBusy);
    let held: i64 = tx
        .query_one(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()",
            &[],
        )
        .unwrap()
        .get(0);
    assert_eq!(held, 0);
}
