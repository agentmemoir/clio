// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests a change that reaches a purged item by another way than the
//! item it names when the sync checks it: the purge comes after the check, the
//! payload is another item, or the change moves a record off a purged carrier.
//!
//! ## Owns
//! - A journal row built before a purge and appended after it
//! - An item change whose payload, or a task or failure whose record, names
//!   another item
//! - A stored task or failure that a change moves to another carrier
//!
//! ## Does not own
//! - A change that names a purged item (`apply_items_erased_tests.rs`)
//! - The store's own decision over a late copy (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when content of a purged item comes back through a change.
//!
//! Test-only. Never compiled into production builds.

use super::apply_items_erased_tests::{KINDS, LATER, again, derived, purged};
use crate::apply::apply_freshness::test_engine;
use crate::apply::{ApplyOutcome, quarantine_stale};
use crate::apply_fixtures::{fixture, run_apply};
use crate::copy_owner::copy_owner_erase_tests::{on_postgres, on_postgres_schema};
use crate::journal_row::journal_row;
use crate::protocol::{ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK};
use clio_store::{
    ComplianceStore, DeadLetterStatus, DekProvider, ERASED_SYNC_PAYLOAD, Store, SyncStore,
};
use serde_json::json;

/// A change that moves a stored task or failure to another carrier loses while the
/// record is still there, as in a store an earlier release erased from. The
/// erasure takes the record, so the change then is a new one.
fn a_record_moved_off_a_purged_carrier(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
    sql: &dyn Fn(&str),
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, source, _) = derived(store, &engine);
    let records = ["task_records", "failure_records"];
    for table in records {
        sql(&format!(
            "CREATE TABLE held_{table} AS SELECT * FROM {table}"
        ));
    }
    source.erase(store);
    let moved = |kind: &str, id: &str| {
        again(&subject.change(kind), id, |content| {
            let carrier = json!(subject.name(&format!("{id} {kind}")));
            content["item"]["id"] = carrier.clone();
            content[kind]["item_id"] = carrier;
        })
    };
    let run = |id: &str, expected: &ApplyOutcome| {
        for kind in [ENTITY_KIND_TASK, ENTITY_KIND_FAILURE] {
            let outcome = run_apply(&engine, &moved(kind, id)).unwrap();
            assert_eq!(&outcome, expected, "{kind} {id}");
        }
    };
    for table in records {
        sql(&format!("INSERT INTO {table} SELECT * FROM held_{table}"));
    }
    run("held", &ApplyOutcome::ConflictLoser);
    for table in records {
        sql(&format!("DELETE FROM {table}"));
    }
    run("new", &ApplyOutcome::Applied);
}

#[test]
fn sqlite_record_moved_off_a_purged_carrier() {
    let (store, kms) = fixture();
    a_record_moved_off_a_purged_carrier(store.as_ref(), kms.as_ref(), &|sql| {
        store.test_execute(sql).unwrap();
    });
}

#[test]
fn postgres_record_moved_off_a_purged_carrier() {
    on_postgres_schema(|schema, store, kms| {
        a_record_moved_off_a_purged_carrier(store, kms, &|sql| schema.execute(sql).unwrap());
    });
}

/// A row that a sync built before an erasure purged the item it names, and
/// appends after it, keeps no content.
fn a_row_built_before_the_purge_keeps_no_content(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, source, _) = derived(store, &engine);
    let rows = KINDS.map(|(kind, _)| {
        let change = again(&subject.change(kind), "in flight", |_| {});
        journal_row(&engine, &change, &change).unwrap()
    });
    source.erase(store);
    for row in &rows {
        store.journal_append(row).unwrap();
        let stored = store.journal_get(&row.bank_id, &row.sync_mutation_id);
        let content = stored.unwrap().unwrap().content_sealed;
        assert_eq!(
            content.as_deref(),
            Some(ERASED_SYNC_PAYLOAD),
            "{}",
            row.entity_kind
        );
    }
}

/// A change whose payload holds another item than the one it names is judged by
/// both: a purged one leaves no content, two live ones a refused change.
fn a_payload_of_another_item_is_checked_too(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), LATER);
    let (subject, _) = purged(store, &engine);
    let bank = subject.bank.as_str();
    // The item or the carrier the change names is a live one.
    let change = |kind: &str, id: &str, payload: &str| {
        let live = subject.name("target");
        let payload = json!(subject.name(payload));
        let mut change = again(&subject.change(kind), id, |content| {
            if kind == ENTITY_KIND_ITEM {
                content["id"] = payload;
            } else {
                content["item"]["id"] = json!(live);
                content[kind]["item_id"] = payload;
            }
        });
        if kind == ENTITY_KIND_ITEM {
            change.entity_id = live;
        }
        change
    };
    let journaled = store.journal_max_seq(bank).unwrap();

    for (kind, carrier) in KINDS {
        let skipped = run_apply(&engine, &change(kind, "applied", carrier)).unwrap();
        assert_eq!(skipped, ApplyOutcome::ConflictLoser, "{kind}");
        let stale = change(kind, "stale", carrier);
        let envelope = serde_json::to_string(&stale).unwrap();
        quarantine_stale(&engine, bank, &stale, &envelope).unwrap();
        let refused = run_apply(&engine, &change(kind, "live", "source")).unwrap();
        assert!(
            matches!(refused, ApplyOutcome::DeadLettered { .. }),
            "{kind} {refused:?}"
        );
    }

    assert_eq!(store.journal_max_seq(bank).unwrap(), journaled);
    let letters = store
        .dead_letter_list(bank, DeadLetterStatus::Open, 10)
        .unwrap();
    assert_eq!(letters.len(), 2 * KINDS.len());
    for row in letters {
        assert_eq!(
            row.envelope_json == ERASED_SYNC_PAYLOAD,
            row.sync_mutation_id.ends_with(" stale"),
            "{}",
            row.sync_mutation_id
        );
    }
}

#[test]
fn sqlite_row_built_before_the_purge_keeps_no_content() {
    let (store, kms) = fixture();
    a_row_built_before_the_purge_keeps_no_content(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_row_built_before_the_purge_keeps_no_content() {
    on_postgres(a_row_built_before_the_purge_keeps_no_content);
}

#[test]
fn sqlite_payload_of_another_item_is_checked_too() {
    let (store, kms) = fixture();
    a_payload_of_another_item_is_checked_too(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_payload_of_another_item_is_checked_too() {
    on_postgres(a_payload_of_another_item_is_checked_too);
}
