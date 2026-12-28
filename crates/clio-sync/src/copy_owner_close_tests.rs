// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a recorded erasure does with a triple
//! close: one whose sender named no subject, and one that names the subject of a
//! purged carrier.
//!
//! ## Owns
//! - A close that matches no triple keeps no content: left behind and late, in
//!   journal rows, dead letters, and the record of a row too large for a pull
//!   page, on both backends
//! - A close that still matches a triple is kept
//! - A close that names its subject goes with the carrier of its triple
//! - The transaction that writes the dead letter of a close checks for an erasure
//!
//! ## Does not own
//! - What an erasure leaves of the copies it can attribute
//!   (`copy_owner_erase_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_erase_tests::{on_postgres, on_postgres_schema, readable};
use super::copy_owner_tests::{earlier_letter, earlier_row};
use super::record_copy_owners;
use crate::apply_fixtures::{edge, fixture, item};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{EARLIER_TRIPLE, STAMP, Subject, store_copy, wire};
use crate::credential_fixtures::unique_name;
use crate::protocol::ENTITY_KIND_TRIPLE;
use clio_store::{
    AssocEdgeRecord, AssocKind, ComplianceStore, CopyTable, DeadLetterStatus, DekProvider,
    ERASED_SYNC_PAYLOAD, HUB_DISTILL_EDGE_RELATIONSHIP, Store, SyncStore,
};

/// Once an erasure has removed a triple, a close of it whose sender named no
/// subject cannot be attributed to anyone, so no copy of it stays readable: not
/// one an earlier build left behind, and not one that arrives afterwards. Before
/// any erasure such a close is kept as it is.
fn an_erasure_leaves_no_readable_close_it_cannot_attribute(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let early = Subject::seed(store);
    let mut unmatched = early.change(EARLIER_TRIPLE);
    unmatched.bank = early.name("a bank without the triple");
    store_copy(store, kms, CopyTable::Journal, unmatched.clone(), false);
    let kept = readable(store, kms, CopyTable::Journal, &unmatched.bank);
    assert!(kept[0].contains(&early.marker), "no erasure yet: {kept:?}");

    let mut left = Vec::new();
    let mut check = |subject: &Subject, table: CopyTable, case: String| {
        let copies = readable(store, kms, table, &subject.bank);
        assert_eq!(copies.len(), 1, "{case}: the row itself stays");
        if copies[0].contains(&subject.marker) {
            left.push(case);
        }
    };
    for sealed in [true, false] {
        let behind = Subject::seed(store);
        let close = behind.change(EARLIER_TRIPLE);
        let row = earlier_row(store, kms, &behind, EARLIER_TRIPLE, sealed);
        let envelope = serde_json::to_string(&wire(&close, sealed)).expect("envelope");
        let letter = earlier_letter(&behind.bank, &close.sync_mutation_id, envelope);
        // Stored after the erasure, as copies its build did not reach are.
        behind.erase(store);
        store.journal_append(&row).expect("journal");
        store.dead_letter_open(&letter).expect("dead letter");
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            check(
                &behind,
                table,
                format!("left behind, {table:?}, sealed: {sealed}"),
            );
            let late = Subject::seed(store);
            late.erase(store);
            store_copy(store, kms, table, late.change(EARLIER_TRIPLE), sealed);
            check(&late, table, format!("late, {table:?}, sealed: {sealed}"));
        }
        // An earlier server's record of a row too large for a pull page holds
        // the row itself.
        let large = Subject::seed(store);
        let row = earlier_row(store, kms, &large, EARLIER_TRIPLE, sealed);
        let whole = row.content_sealed.clone().expect("content");
        let record = earlier_letter(&large.bank, &row.sync_mutation_id, whole);
        large.erase(store);
        store.journal_append(&row).expect("journal");
        store.dead_letter_open(&record).expect("dead letter");
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        let records = store.dead_letter_list(&large.bank, DeadLetterStatus::Open, 50);
        let kept = records.expect("dead letters").remove(0).envelope_json;
        assert_eq!(kept, ERASED_SYNC_PAYLOAD, "whole row, sealed: {sealed}");
    }
    assert!(left.is_empty(), "closes left readable: {left:#?}");
}

#[test]
fn an_erasure_leaves_no_readable_close_it_cannot_attribute_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_readable_close_it_cannot_attribute(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_readable_close_it_cannot_attribute_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_readable_close_it_cannot_attribute(store, kms));
}

/// A close that names its subject goes with the carrier of its triple, also when the
/// erasure of someone else purges that carrier because it was built from their item.
fn a_purged_carrier_takes_the_closes_that_name_its_subject(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    for sealed in [true, false] {
        let owner = Subject::seed(store);
        let source = Subject {
            bank: owner.bank.clone(),
            id: unique_name("subject"),
            marker: unique_name("marker"),
        };
        let (bank, id) = (&source.bank, source.name("their-item"));
        store
            .create_memory_item(&item(bank, &id, &source.id, STAMP, "text"), "seed")
            .expect("source item");
        store
            .put_assoc_edge(&AssocEdgeRecord {
                assoc_kind: AssocKind::Explicit,
                relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
                ..edge(bank, "built-from", &owner.name("carrier"), &id, STAMP)
            })
            .expect("link");
        let close = owner.change(ENTITY_KIND_TRIPLE);
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let mut close = close.clone();
            close.sync_mutation_id = owner.name(&format!("{table:?}"));
            store_copy(store, kms, table, close, sealed);
            let before = readable(store, kms, table, bank);
            assert!(before[0].contains(&owner.marker), "{before:?}");
        }

        source.erase(store);

        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let left = readable(store, kms, table, bank);
            assert_eq!(left.len(), 1, "the row itself stays");
            let case = format!("{table:?}, sealed: {sealed}");
            assert!(!left[0].contains(&owner.marker), "{case}: {left:?}");
        }
    }
}

#[test]
fn a_purged_carrier_takes_the_closes_that_name_its_subject_on_sqlite() {
    let (store, kms) = fixture();
    a_purged_carrier_takes_the_closes_that_name_its_subject(store.as_ref(), kms.as_ref());
}

#[test]
fn a_purged_carrier_takes_the_closes_that_name_its_subject_on_postgres() {
    on_postgres(|store, kms| a_purged_carrier_takes_the_closes_that_name_its_subject(store, kms));
}

/// A close that still matches a triple belongs to that triple's subject, so the
/// erasure of someone else keeps it: one stored before that erasure and one that
/// arrives after it.
fn an_erasure_keeps_a_close_of_a_triple_another_subject_still_has(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let behind = [true, false].map(|sealed| {
        let behind = Subject::seed(store);
        let close = behind.change(EARLIER_TRIPLE);
        let row = earlier_row(store, kms, &behind, EARLIER_TRIPLE, sealed);
        let envelope = serde_json::to_string(&wire(&close, sealed)).expect("envelope");
        let letter = earlier_letter(&behind.bank, &close.sync_mutation_id, envelope);
        store.journal_append(&row).expect("journal");
        store.dead_letter_open(&letter).expect("dead letter");
        (sealed, behind)
    });
    Subject::seed(store).erase(store);
    record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
    for (sealed, behind) in behind {
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let late = Subject::seed(store);
            store_copy(store, kms, table, late.change(EARLIER_TRIPLE), sealed);
            for (when, subject) in [("left behind", &behind), ("late", &late)] {
                let copies = readable(store, kms, table, &subject.bank);
                assert!(
                    copies[0].contains(&subject.marker),
                    "{when}, {table:?}, sealed: {sealed}: {copies:?}"
                );
            }
        }
    }
}

#[test]
fn an_erasure_keeps_a_close_of_a_triple_another_subject_still_has_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_keeps_a_close_of_a_triple_another_subject_still_has(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_keeps_a_close_of_a_triple_another_subject_still_has_on_postgres() {
    on_postgres(|store, kms| {
        an_erasure_keeps_a_close_of_a_triple_another_subject_still_has(store, kms);
    });
}

/// A trigger records an erasure inside the transaction that writes the dead letter. The
/// close that matches no triple keeps no content there.
#[test]
fn the_write_of_an_unmatched_close_checks_for_an_erasure_on_postgres() {
    for sealed in [true, false] {
        on_postgres_schema(|schema, store, kms| {
            schema
                .execute(
                    "CREATE FUNCTION record_erasure() RETURNS trigger LANGUAGE plpgsql AS $$
                     BEGIN
                       INSERT INTO subject_keys (subject_id, dek_ref, status, shredded_at, created_at)
                       VALUES ('erased', 'ref', 'shredded', NEW.first_seen, NEW.first_seen);
                       RETURN NEW;
                     END $$;
                     CREATE TRIGGER record_erasure BEFORE INSERT ON sync_dead_letter
                       FOR EACH ROW EXECUTE FUNCTION record_erasure();",
                )
                .expect("trigger");
            let subject = Subject::seed(store);
            let mut close = subject.change(EARLIER_TRIPLE);
            close.bank = subject.name("a bank without the triple");
            let bank = close.bank.clone();
            let sync: &dyn SyncStore = store;
            assert!(!sync.records_erasure().expect("read"), "no erasure yet");

            store_copy(store, kms, CopyTable::DeadLetter, close, sealed);

            let rows = store.dead_letter_list(&bank, DeadLetterStatus::Open, 50);
            let kept = rows.expect("dead letters").remove(0).envelope_json;
            assert_eq!(kept, ERASED_SYNC_PAYLOAD, "sealed: {sealed}");
        });
    }
}
