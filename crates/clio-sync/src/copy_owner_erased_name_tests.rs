// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the sync copies of a belief whose text name was erased,
//! while the owner of a copy is the keyed form of that name.
//!
//! ## Owns
//! - The journal row and the dead letter of a change that arrives after the erasure
//! - The copies stored without an owner before it
//!
//! ## Does not own
//! - The owner of a copy (`copy_owner_tests`)
//!
//! ## Boundary
//!
//! A change to which name of a belief an erasure is asked for should normally
//! update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_erase_tests::{on_postgres, readable};
use super::copy_owner_tests::{earlier_letter, earlier_row};
use super::record_copy_owners;
use crate::apply::apply_freshness::test_engine;
use crate::apply::quarantine;
use crate::apply_fixtures::{fixture, item};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{STAMP, Subject, wire};
use crate::journal_row::journal_row;
use crate::protocol::ENTITY_KIND_BELIEF;
use clio_store::{ComplianceStore, CopyTable, DekProvider, ERASED_SYNC_PAYLOAD, Store, SyncStore};

/// A subject that is the text name of its own belief, with a record of its own
/// that an erasure finds.
fn text_name(store: &impl Store) -> Subject {
    let mut subject = Subject::seed(store);
    subject.id = format!("belief:{}", subject.marker);
    let named = item(
        &subject.bank,
        &subject.name("named"),
        &subject.id,
        STAMP,
        "x",
    );
    store.create_memory_item(&named, "seed").expect("item");
    subject
}

fn no_copy_stays_readable(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let key = paired_key();
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    for sealed in [true, false] {
        // Stored without an owner, and found by a later pass.
        let subject = text_name(store);
        let row = earlier_row(store, kms, &subject, ENTITY_KIND_BELIEF, sealed);
        let opened = subject.change(ENTITY_KIND_BELIEF);
        let envelope = serde_json::to_string(&wire(&opened, sealed)).expect("envelope");
        subject.erase(store);
        store.journal_append(&row).expect("journal");
        let letter = earlier_letter(&subject.bank, &opened.sync_mutation_id, envelope);
        store.dead_letter_open(&letter).expect("dead letter");
        record_copy_owners(store, &[&key], Some(kms)).expect("owners");
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let left = readable(store, kms, table, &subject.bank);
            let case = format!("{table:?}, sealed: {sealed}: {left:?}");
            assert_eq!(left.len(), 1, "{case}");
            assert!(!left[0].contains(&subject.marker), "{case}");
        }

        // Arrives after the erasure.
        let late = text_name(store);
        late.erase(store);
        let opened = late.change(ENTITY_KIND_BELIEF);
        let sent = wire(&opened, sealed);
        let row = journal_row(&engine, &opened, &sent).expect("journal row");
        assert_eq!(row.content_sealed.as_deref(), Some(ERASED_SYNC_PAYLOAD));
        let envelope = serde_json::to_string(&sent).expect("envelope");
        quarantine(
            &engine,
            &late.bank,
            &opened,
            &envelope,
            "malformed",
            "refused",
        )
        .expect("dead letter");
        let left = readable(store, kms, CopyTable::DeadLetter, &late.bank);
        assert_eq!(left.len(), 1, "sealed: {sealed}");
        assert!(
            !left[0].contains(&late.marker),
            "sealed: {sealed}: {left:?}"
        );
    }
}

#[test]
fn no_copy_of_an_erased_text_name_stays_readable() {
    let (store, kms) = fixture();
    no_copy_stays_readable(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_no_copy_of_an_erased_text_name_stays_readable() {
    on_postgres(|store, kms| no_copy_stays_readable(store, kms));
}
