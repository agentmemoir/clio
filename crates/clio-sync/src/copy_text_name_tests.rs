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
//! - The copies an earlier version stored with only the keyed owner
//! - The copies stored while the erasure starts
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

use crate::apply::apply_freshness::test_engine;
use crate::apply::quarantine;
use crate::apply_fixtures::{fixture, item};
use crate::client::client_tests::paired_key;
use crate::copy_owner::copy_owner_erase_tests::{on_postgres, readable};
use crate::copy_owner::copy_owner_tests::{earlier_letter, earlier_row};
use crate::copy_owner::{record_copy_owners, record_owners_before_erasure};
use crate::copy_owner_fixtures::{STAMP, Subject, store_copy, wire};
use crate::journal_row::journal_row;
use crate::protocol::{ENTITY_KIND_BELIEF, ENTITY_KIND_PERSONA, SyncContent};
use clio_store::{
    ComplianceStore, CopyOwner, CopyTable, DekProvider, ERASED_SYNC_PAYLOAD, Store, SyncStore,
};

/// A subject that is the text name of its own belief, with a record of its own
/// that an erasure finds.
pub(crate) fn text_name(store: &impl Store) -> Subject {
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
        store.journal_append(&row).expect("journal");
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
        for table in TABLES {
            let left = readable(store, kms, table, &late.bank);
            assert_eq!(left.len(), 1, "{table:?}, sealed: {sealed}");
            assert!(
                !left[0].contains(&late.marker),
                "{table:?}, sealed: {sealed}: {left:?}"
            );
        }
    }
}

const TABLES: [CopyTable; 2] = [CopyTable::Journal, CopyTable::DeadLetter];

/// Keep the belief change of `subject` in both tables with only the keyed owner, as
/// an earlier version stored it. A
/// change that no sync key seals leaves the whole journal row as its dead letter.
pub(crate) fn owned_copies(
    store: &(impl Store + SyncStore),
    kms: &dyn DekProvider,
    subject: &Subject,
    sealed: bool,
) {
    let opened = subject.change(ENTITY_KIND_BELIEF);
    store_copy(store, kms, CopyTable::Journal, opened.clone(), sealed);
    let rows = store.journal_list_since(&subject.bank, 0, 5).expect("rows");
    assert_eq!(rows.len(), 1);
    let owner = CopyOwner {
        subjects: vec![format!("belief:{}", opened.entity_id)],
        ..CopyOwner::default()
    };
    let id = &opened.sync_mutation_id;
    store
        .settle_belief_copy(CopyTable::Journal, &subject.bank, id, Some(&owner))
        .expect("the owner of an earlier version");
    let mut letter = earlier_letter(
        &subject.bank,
        &opened.sync_mutation_id,
        if sealed {
            serde_json::to_string(&wire(&opened, true)).expect("envelope")
        } else {
            rows[0].content_sealed.clone().expect("content")
        },
    );
    letter.copy_owner = Some(owner);
    store.dead_letter_open(&letter).expect("dead letter");
}

fn all_copies(store: &impl SyncStore, kms: &dyn DekProvider, subject: &Subject) -> [String; 2] {
    TABLES.map(|table| readable(store, kms, table, &subject.bank).concat())
}

/// An erasure of the text name blanks the copies that record the keyed owner, the
/// ones an earlier version left behind included. The copies of a belief whose name
/// was not erased stay as they are.
fn a_copy_with_the_keyed_owner_is_reached(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let kept = [true, false].map(|sealed| {
        let kept = text_name(store);
        owned_copies(store, kms, &kept, sealed);
        kept
    });
    let before = kept.each_ref().map(|kept| all_copies(store, kms, kept));
    for (sealed, already_erased) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("sealed: {sealed}, erased by an earlier version: {already_erased}");
        let gone = text_name(store);
        owned_copies(store, kms, &gone, sealed);
        if already_erased {
            gone.erase(store);
            record_copy_owners(store, &[&paired_key()], Some(kms)).expect("start of a sync");
        } else {
            record_owners_before_erasure(store, kms, &gone.id, || Ok(vec![paired_key()]))
                .expect("start of an erasure");
            for table in TABLES {
                let rows = readable(store, kms, table, &gone.bank);
                assert!(!rows[0].contains(ERASED_SYNC_PAYLOAD), "{case}: too early");
            }
            for row in store.journal_list_since(&gone.bank, 0, 5).expect("rows") {
                let owner = format!("{:?}", row.copy_owner);
                assert!(!owner.contains(&gone.marker), "{case}: {owner}");
            }
            gone.erase(store);
        }
        for left in all_copies(store, kms, &gone) {
            assert!(!left.is_empty(), "{case}: the row itself stays");
            assert!(!left.contains(&gone.marker), "{case}: {left}");
        }
        for table in TABLES {
            let left = readable(store, kms, table, &gone.bank);
            assert!(left[0].contains("erased"), "{case}: {left:?}");
        }
    }
    let after = kept.each_ref().map(|kept| all_copies(store, kms, kept));
    assert_eq!(after, before);
}

/// A copy stored after the start of an erasure read the copies, and before the
/// erasure commits, is blanked with the others. The copy of another belief stays.
fn a_copy_stored_while_an_erasure_starts_is_reached(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    for sealed in [true, false] {
        let [gone, kept] = [(); 2].map(|()| text_name(store));
        record_owners_before_erasure(store, kms, &gone.id, || Ok(vec![paired_key()]))
            .expect("start of an erasure");
        for subject in [&gone, &kept] {
            let opened = subject.change(ENTITY_KIND_BELIEF);
            store_copy(store, kms, CopyTable::Journal, opened.clone(), sealed);
            let sent = serde_json::to_string(&wire(&opened, sealed)).expect("envelope");
            quarantine(
                &engine,
                &subject.bank,
                &opened,
                &sent,
                "malformed",
                "refused",
            )
            .expect("dead letter");
            for row in store.journal_list_since(&subject.bank, 0, 5).expect("rows") {
                let owner = format!("{:?}", row.copy_owner);
                assert!(!owner.contains(&subject.marker), "{owner}");
            }
        }
        let before = all_copies(store, kms, &kept);

        gone.erase(store);

        for left in all_copies(store, kms, &gone) {
            assert!(left.contains("erased"), "sealed: {sealed}: {left}");
            assert!(!left.contains(&gone.marker), "sealed: {sealed}: {left}");
        }
        assert_eq!(all_copies(store, kms, &kept), before);
        assert!(before.iter().all(|copy| copy.contains(&kept.marker)));
    }
}

/// A persona change belongs to its bank, and its sender can still name a belief subject
/// beside the entry. A bank without persona content records no persona erasure, so the
/// name alone decides over such a change that arrives after the erasure.
fn a_late_persona_change_that_holds_the_name_is_reached(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    let mut left = Vec::new();
    for (sealed, erased) in [(true, true), (false, true), (true, false), (false, false)] {
        let subject = text_name(store);
        if erased {
            subject.erase(store);
        }
        let mut opened = subject.change(ENTITY_KIND_PERSONA);
        let mut content = opened.content_value().clone();
        content["subject_id"] = subject.id.clone().into();
        content["proposition"] = subject.marker.clone().into();
        content["id"] = subject.name("belief").into();
        opened.content_hash = crate::apply_fixtures::hash_of(&content);
        opened.content = SyncContent::Plain(content);
        let sent = wire(&opened, sealed);
        let row = journal_row(&engine, &opened, &sent).expect("journal row");
        store.journal_append(&row).expect("journal");
        let envelope = serde_json::to_string(&sent).expect("envelope");
        quarantine(
            &engine,
            &subject.bank,
            &opened,
            &envelope,
            "malformed",
            "refused",
        )
        .expect("dead letter");
        for (table, copy) in TABLES.iter().zip(all_copies(store, kms, &subject)) {
            if copy.contains(&subject.marker) == erased {
                left.push(format!("{table:?}, sealed: {sealed}, erased: {erased}"));
            }
        }
    }
    assert!(left.is_empty(), "{left:#?}");
}

#[test]
fn an_erased_text_name_reaches_a_late_persona_change() {
    let (store, kms) = fixture();
    a_late_persona_change_that_holds_the_name_is_reached(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_an_erased_text_name_reaches_a_late_persona_change() {
    on_postgres(|store, kms| a_late_persona_change_that_holds_the_name_is_reached(store, kms));
}

#[test]
fn an_erased_text_name_reaches_a_copy_stored_while_it_starts() {
    let (store, kms) = fixture();
    a_copy_stored_while_an_erasure_starts_is_reached(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_an_erased_text_name_reaches_a_copy_stored_while_it_starts() {
    on_postgres(|store, kms| a_copy_stored_while_an_erasure_starts_is_reached(store, kms));
}

/// The sync keys are read for a text name only while a copy needs one, and a key
/// store that cannot be read refuses the erasure.
#[test]
fn an_erasure_of_a_text_name_reads_the_sync_keys_only_when_a_copy_needs_one() {
    let (store, kms) = fixture();
    let (store, kms) = (store.as_ref(), kms.as_ref());
    let locked = || {
        let code = clio_types::ErrorCode::ConfigCorrupt;
        Err(clio_types::AmError::new(code, "the key store is locked"))
    };
    let subject = text_name(store);
    owned_copies(store, kms, &subject, false);
    record_owners_before_erasure(store, kms, &subject.id, locked).expect("no key needed");
    owned_copies(store, kms, &text_name(store), true);
    record_owners_before_erasure(store, kms, "s-other", locked).expect("not a text name");
    record_owners_before_erasure(store, kms, &subject.id, locked).expect_err("a key is needed");
}

#[test]
fn an_erased_text_name_reaches_a_copy_with_the_keyed_owner() {
    let (store, kms) = fixture();
    a_copy_with_the_keyed_owner_is_reached(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_an_erased_text_name_reaches_a_copy_with_the_keyed_owner() {
    on_postgres(|store, kms| a_copy_with_the_keyed_owner_is_reached(store, kms));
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
