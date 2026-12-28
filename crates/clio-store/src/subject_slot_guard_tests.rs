// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the write guards which seal
//! nothing read the erased marker of the bank and subject.
//!
//! ## Owns
//! - The client-encrypted item, edge, belief append, copy owner, and key-row
//!   write cases, the guard of the key-row update, and their runs on SQLite
//!
//! ## Does not own
//! - Writes that seal content (`subject_slot_tests`)
//!
//! ## Boundary
//!
//! A new guard on the erased marker should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::subject_slot_fixtures::{
    NO_REFS, SlotStore, give_own_key, shared_refs, shred_own_key, shred_shared_key,
};
use crate::batch_model::BatchWrite;
use crate::batch_test_support_tests::{item, store};
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::copy_owner::{CopyTable, OwnedCopy};
use crate::copy_owner_fixtures::{journal, owned_by};
use crate::erase_test_support::on_shared_slot;
use crate::model::{AssocEdgeRecord, AssocKind, OpaqueItemRecord};
use crate::test_unique::unique;
use clio_types::{AmError, ConfidenceEntry, ErrorCode, SourceType};

type Guarded<S> = fn(&S, &str, &str) -> Result<(), AmError>;

fn put_opaque<S: SlotStore>(store: &S, bank: &str, subject: &str) -> Result<(), AmError> {
    store.apply_batch(&[BatchWrite::PutOpaqueItem {
        item: OpaqueItemRecord {
            id: format!("{bank}-opaque"),
            bank_id: bank.into(),
            subject_id: subject.into(),
            kind: "semantic".into(),
            category: Some("schema".into()),
            episodic_type: None,
            epistemic_kind: "fact".into(),
            source_type: None,
            confidence: None,
            admission_score: None,
            source_ref: None,
            valid_from: "t0".into(),
            valid_until: None,
            tx_from: "t0".into(),
            tx_until: None,
            created_at: "t0".into(),
            updated_at: "t0".into(),
            content_cipher: "client-sealed".into(),
        },
        actor: "agent".into(),
    }])
}

fn put_edge<S: SlotStore>(store: &S, bank: &str, _subject: &str) -> Result<(), AmError> {
    store.put_assoc_edge(&AssocEdgeRecord {
        id: format!("{bank}-edge"),
        bank_id: bank.into(),
        source_id: format!("{bank}-live"),
        target_id: format!("{bank}-guarded"),
        assoc_kind: AssocKind::Explicit,
        relationship: None,
        weight: 0.5,
        last_updated_at: "t1".into(),
    })
}

fn reinforce_edge<S: SlotStore>(store: &S, bank: &str, _subject: &str) -> Result<(), AmError> {
    let (a, b) = (format!("{bank}-live"), format!("{bank}-guarded"));
    store
        .reinforce_assoc_edge(bank, &a, &b, 1_000, 0.5)
        .map(drop)
}

fn append_belief<S: SlotStore>(store: &S, bank: &str, _subject: &str) -> Result<(), AmError> {
    let entry = ConfidenceEntry::new("2026-07-14", 0.6, "turn_2", SourceType::UserStated)?;
    store.append_confidence(bank, &format!("{bank}-belief"), &entry, "agent")
}

fn guarded_writes<S: SlotStore>() -> [(&'static str, Guarded<S>); 4] {
    [
        ("client-encrypted item", put_opaque),
        ("edge", put_edge),
        ("reinforced edge", reinforce_edge),
        ("belief append", append_belief),
    ]
}

/// An item of another subject, and an item and a belief of `subject`.
fn seed(store: &impl SlotStore, bank: &str, subject: &str) {
    store
        .create_memory_item(&item(&format!("{bank}-live"), bank), "agent")
        .unwrap();
    let mut guarded = item(&format!("{bank}-guarded"), bank);
    guarded.subject_id = subject.to_owned();
    store.create_memory_item(&guarded, "agent").unwrap();
    let belief = mk_belief(&format!("{bank}-belief"), bank, subject);
    store.create_belief(&belief, "agent").unwrap();
}

pub(crate) fn an_erased_own_key_refuses_its_guarded_writes<S: SlotStore>(store: &S) {
    let (bank, other) = (unique("b-guard"), unique("b-guard-other"));
    let subject = unique("s-guard");
    give_own_key(store, &bank, &subject);
    store.sql(&on_shared_slot(&[&other], &subject));
    seed(store, &bank, &subject);
    seed(store, &other, &subject);
    shred_own_key(store, &bank, &subject);
    for (name, write) in guarded_writes::<S>() {
        let err = write(store, &bank, &subject).expect_err(name);
        assert_eq!(err.code, ErrorCode::ErasedSubject, "{name}: {err}");
        write(store, &other, &subject).unwrap_or_else(|err| panic!("{name}: {err}"));
    }
    shred_shared_key(store, &subject);
    for (name, write) in guarded_writes::<S>() {
        let err = write(store, &other, &subject).expect_err(name);
        assert_eq!(err.code, ErrorCode::ErasedSubject, "{name}: {err}");
    }
}

pub(crate) fn an_erased_shared_key_spares_guarded_writes<S: SlotStore>(store: &S) {
    let (bank, subject) = (unique("b-guard-live"), unique("s-guard-live"));
    give_own_key(store, &bank, &subject);
    shred_shared_key(store, &subject);
    seed(store, &bank, &subject);
    for (name, write) in guarded_writes::<S>() {
        write(store, &bank, &subject).unwrap_or_else(|err| panic!("{name}: {err}"));
    }
}

pub(crate) fn a_copy_owner_is_judged_in_its_bank(store: &impl SlotStore) {
    let (bank, other) = (unique("b-copy"), unique("b-copy-other"));
    let subject = unique("s-copy");
    give_own_key(store, &bank, &subject);
    shred_own_key(store, &bank, &subject);
    for named in [&bank, &other] {
        store
            .journal_append(&journal(named, "copy", "item", None))
            .unwrap();
    }
    let copies = [&bank, &other].map(|named| OwnedCopy {
        bank_id: named.clone(),
        sync_mutation_id: format!("{named}-copy"),
        owner: owned_by(&subject),
        unnamed: false,
    });
    store
        .record_copy_owners(CopyTable::Journal, &copies)
        .unwrap();
    let stored = |named: &str| {
        let row = store.journal_get(named, &format!("{named}-copy")).unwrap();
        row.expect("the row stays")
    };
    assert_eq!(
        stored(&bank).content_sealed.as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
    assert_eq!(stored(&other).copy_owner, Some(owned_by(&subject)));
}

pub(crate) fn the_key_row_write_refuses_a_shredded_pair_row(store: &impl SlotStore) {
    let (bank, subject) = (unique("b-late"), unique("s-late"));
    give_own_key(store, &bank, &subject);
    shred_own_key(store, &bank, &subject);
    // The resolver refuses first, so the guard of the update is met directly.
    let refused = store.record_key(&bank, &subject, "ref-late");
    assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
    let own = "SELECT dek_ref FROM subject_bank_keys WHERE bank_id = $1";
    assert_eq!(store.strings(own, &bank), ["unset"]);
}

pub(crate) fn a_key_ref_goes_to_the_bank_row(store: &impl SlotStore) {
    let (bank, other) = (unique("b-ref"), unique("b-ref-other"));
    let subject = unique("s-ref");
    let erased = |named: &str| store.erased(named, &subject);
    give_own_key(store, &bank, &subject);
    store
        .upsert_subject_key_ref(&bank, &subject, "ref-own", "shredded")
        .unwrap();
    let own = "SELECT dek_ref FROM subject_bank_keys WHERE bank_id = $1";
    assert_eq!(store.strings(own, &bank), ["ref-own"]);
    assert_eq!(shared_refs(store, &subject), NO_REFS);
    assert!(erased(&bank));
    assert!(!erased(&other));

    store
        .upsert_subject_key_ref(&other, &subject, "ref-shared", "shredded")
        .unwrap();
    assert_eq!(shared_refs(store, &subject), ["ref-shared"]);
    assert!(erased(&other));
    store
        .upsert_subject_key_ref(&bank, &subject, "ref-live", "active")
        .unwrap();
    assert!(!erased(&bank), "the row of the pair decides");
}

#[test]
fn an_erased_own_key_refuses_guarded_writes_of_that_bank_only() {
    an_erased_own_key_refuses_its_guarded_writes(&store());
}

#[test]
fn an_erased_shared_key_does_not_refuse_guarded_writes_of_a_live_own_key() {
    an_erased_shared_key_spares_guarded_writes(&store());
}

#[test]
fn a_copy_owner_is_judged_in_the_bank_of_the_copy() {
    a_copy_owner_is_judged_in_its_bank(&store());
}

#[test]
fn the_key_row_write_refuses_a_shredded_row_of_the_pair() {
    the_key_row_write_refuses_a_shredded_pair_row(&store());
}

#[test]
fn a_key_ref_goes_to_the_row_the_bank_uses() {
    a_key_ref_goes_to_the_bank_row(&store());
}
