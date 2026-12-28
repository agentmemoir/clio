// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the erasure of a subject empties every
//! stored persona copy that names it, on SQLite and Postgres.
//!
//! ## Owns
//! - A persona copy without an owner, sealed with a sync key or by this server, that is
//!   stored before the erasure or after it
//!
//! ## Does not own
//! - The persona content of the erased bank (the store's persona purge)
//! - A persona change that arrives after the erasure (`copy_text_name_tests`)
//!
//! ## Boundary
//!
//! A new way to store a persona copy should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_erase_tests::{on_postgres, readable};
use super::copy_owner_tests::earlier_letter;
use super::{record_copy_owners, record_owners_before_erasure};
use crate::apply::apply_freshness::test_engine;
use crate::apply_fixtures::fixture;
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{STAMP, Subject, wire};
use crate::credential_fixtures::unique_name;
use crate::journal_row::journal_row;
use crate::protocol::{ENTITY_KIND_PERSONA, SyncContent, SyncMutation};
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    ComplianceStore, CopyTable, DekProvider, Store, SyncDeadLetterRow, SyncJournalRow, SyncStore,
};

/// The persona change of `subject` in `bank`, which names it when `named`.
fn persona(subject: &Subject, bank: &str, named: bool) -> SyncMutation {
    let mut change = subject.change(ENTITY_KIND_PERSONA);
    change.bank = bank.to_owned();
    let mut content = change.content_value().clone();
    if named {
        content["subject_id"] = subject.id.clone().into();
    }
    change.content_hash = crate::apply_fixtures::hash_of(&content);
    change.content = SyncContent::Plain(content);
    change
}

/// Both copies of `opened`, without an owner.
fn copies(
    store: &(impl Store + SyncStore),
    kms: &dyn DekProvider,
    opened: &SyncMutation,
    sealed: bool,
) -> (SyncJournalRow, SyncDeadLetterRow) {
    let sent = wire(opened, sealed);
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    let row = SyncJournalRow {
        copy_owner: None,
        ..journal_row(&engine, opened, &sent).expect("journal row")
    };
    let envelope = serde_json::to_string(&sent).expect("envelope");
    (
        row,
        earlier_letter(&opened.bank, &opened.sync_mutation_id, envelope),
    )
}

fn an_erasure_empties_the_persona_copies_that_name_its_subject(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
    sql: impl Fn(&str),
) {
    let mut wrong = Vec::new();
    let mut check = |case: &str, subject: &Subject, bank: &str, stays: bool| {
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let left = readable(store, kms, table, bank);
            assert_eq!(left.len(), 1, "{case}, {table:?}: the row itself stays");
            if left[0].contains(&subject.marker) != stays {
                wrong.push(format!("{case}, {table:?}"));
            }
        }
    };
    let add = |(row, letter): &(SyncJournalRow, SyncDeadLetterRow)| {
        store.journal_append(row).expect("journal");
        store.dead_letter_open(letter).expect("dead letter");
    };
    for (sealed, named) in [(true, true), (false, true), (true, false), (false, false)] {
        let case = |when: &str| format!("{when}, sealed: {sealed}, named: {named}");
        // The shared key covers both banks. The second has no item of the subject, so its
        // persona content stays, and only the name reaches a copy there.
        let [bank, elsewhere, id] = ["bank", "elsewhere", "subject"].map(unique_name);
        sql(&on_shared_slot(&[&bank, &elsewhere], &id));
        let before = Subject::seed_as(store, bank, id);
        let change = persona(&before, &elsewhere, named);
        add(&copies(store, kms, &change, sealed));
        let keys = || Ok(vec![paired_key()]);
        record_owners_before_erasure(store, kms, &before.id, keys).expect("owners");
        check(&case("recorded"), &before, &elsewhere, true);
        before.erase(store);
        check(&case("before"), &before, &elsewhere, !named);

        let after = Subject::seed(store);
        let both = copies(store, kms, &persona(&after, &after.bank, named), sealed);
        after.erase(store);
        add(&both);
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        check(&case("after"), &after, &after.bank, !named);
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_erasure_empties_the_persona_copies_that_name_its_subject_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_empties_the_persona_copies_that_name_its_subject(
        store.as_ref(),
        kms.as_ref(),
        |statement| store.test_execute(statement).expect("sql"),
    );
}

#[test]
fn an_erasure_empties_the_persona_copies_that_name_its_subject_on_postgres() {
    on_postgres(|store, kms| {
        an_erasure_empties_the_persona_copies_that_name_its_subject(store, kms, |statement| {
            store.test_execute(statement).expect("sql");
        });
    });
}
