// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of which key slot's denial refuses a
//! subject in one bank, on both backends.
//!
//! ## Owns
//! - The verdict for a plain and for a sealed mutation, per state of the key row
//! - The slots an applied carrier records a denial for
//!
//! ## Does not own
//! - The erased markers without a denial (`apply_bank_marker_tests`)
//! - The authority itself (`denial_fixtures`)
//!
//! ## Boundary
//!
//! A change to how a bank's slot is matched to a denial should normally update
//! tests here.
//!
//! Test-only. Never compiled into production builds.

use super::{DenialCarrier, denial_mutation};
use crate::apply::{ApplyOutcome, apply_mutation_guarded};
use crate::bank_marker_fixtures::{Node, OwnRow, on_postgres, on_sqlite};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{STAMP, Subject, wire};
use crate::credential_fixtures::secret;
use crate::denial_fixtures::FakeDenial;
use crate::denial_guard::{sealed_verdict, subject_verdict};
use crate::protocol::ENTITY_KIND_ITEM;
use clio_store::{DenialVerdict, ErasureDenial};
use clio_types::ErrorCode;
use std::slice;

/// The verdict for one item of the subject, the same plain and sealed.
fn verdict(node: &Node<'_>, denial: &FakeDenial, bank: &Subject) -> DenialVerdict {
    let plain = bank.change(ENTITY_KIND_ITEM);
    let verdict = subject_verdict(denial, node.sync, &plain).expect("plain verdict");
    let sealed = sealed_verdict(denial, node.sync, &paired_key(), &wire(&plain, true));
    assert_eq!(sealed.expect("sealed verdict"), verdict);
    verdict
}

fn a_denial_of_an_own_slot_reaches_its_bank_only(node: &Node<'_>) {
    let subject = secret("subject");
    let denied = node.bank(&subject, OwnRow::Live);
    let live = node.bank(&subject, OwnRow::Live);
    let shared = node.bank(&subject, OwnRow::None);
    let denial = FakeDenial::new("fp-1");
    denial
        .record_denial(&subject, Some(&denied.bank), slice::from_ref(&denied.bank))
        .expect("record");
    assert_eq!(verdict(node, &denial, &denied), DenialVerdict::Denied);
    assert_eq!(verdict(node, &denial, &live), DenialVerdict::Clear);
    assert_eq!(verdict(node, &denial, &shared), DenialVerdict::Clear);
}

fn a_denial_of_the_shared_slot_spares_a_bank_with_a_live_own_slot(node: &Node<'_>) {
    let subject = secret("subject");
    let live = node.bank(&subject, OwnRow::Live);
    let shared = node.bank(&subject, OwnRow::None);
    let erased = node.bank(&subject, OwnRow::Erased);
    let denial = FakeDenial::new("fp-1");
    denial.deny(&subject, &[&shared.bank]);
    assert_eq!(verdict(node, &denial, &live), DenialVerdict::Clear);
    assert_eq!(verdict(node, &denial, &shared), DenialVerdict::Denied);
    assert_eq!(verdict(node, &denial, &erased), DenialVerdict::Denied);
}

/// An authority that cannot be read clears no bank, whatever slot it uses.
fn an_unreadable_authority_clears_no_bank(node: &Node<'_>) {
    let subject = secret("subject");
    let denial = FakeDenial::new("fp-1");
    denial.damage();
    for row in [OwnRow::None, OwnRow::Live, OwnRow::Erased] {
        let bank = node.bank(&subject, row);
        let answer = verdict(node, &denial, &bank);
        assert_eq!(answer, DenialVerdict::AuthorityUnavailable);
    }
}

/// A carrier names banks, not slots, so it reaches each bank it covers whether
/// the bank has a slot of its own or not, and no other bank.
fn a_carrier_reaches_the_slot_of_every_bank_it_covers(node: &Node<'_>) {
    let subject = secret("subject");
    let covered = [
        node.bank(&subject, OwnRow::Live),
        node.bank(&subject, OwnRow::None),
    ];
    let other = node.bank(&subject, OwnRow::Live);
    let banks = [covered[0].bank.as_str(), covered[1].bank.as_str()];
    let carrier = DenialCarrier::new("req-1", &banks);
    let m = denial_mutation(banks[0], &subject, &carrier, "dev-a", STAMP);
    let denial = FakeDenial::new("fp-1");
    let envelope = serde_json::to_string(&m).expect("envelope");
    let applied = apply_mutation_guarded(&node.engine(), Some(denial.as_ref()), &m, &envelope)
        .expect("carrier");
    assert_eq!(applied.outcome, ApplyOutcome::Applied);
    let proof = applied.denial_proof.expect("proof");
    assert_eq!(
        proof.generation,
        denial.generation(),
        "nothing is recorded after the proof"
    );
    for bank in &covered {
        assert_eq!(verdict(node, &denial, bank), DenialVerdict::Denied);
    }
    assert_eq!(verdict(node, &denial, &other), DenialVerdict::Clear);
}

#[test]
fn a_carrier_with_a_blank_bank_records_no_denial() {
    on_sqlite(|node| {
        let denial = FakeDenial::new("fp-1");
        let carrier = DenialCarrier::new("req-1", &["bank-a", " "]);
        let m = denial_mutation("bank-a", "subject", &carrier, "dev-a", STAMP);
        let envelope = serde_json::to_string(&m).expect("envelope");
        let engine = node.engine();
        match apply_mutation_guarded(&engine, Some(denial.as_ref()), &m, &envelope) {
            Ok(result) => assert_ne!(result.outcome, ApplyOutcome::Applied),
            Err(err) => assert_eq!(err.code, ErrorCode::InvalidArgument),
        }
        assert_eq!(denial.generation(), 0);
    });
}

#[test]
fn a_denial_of_an_own_slot_reaches_its_bank_only_on_sqlite() {
    on_sqlite(a_denial_of_an_own_slot_reaches_its_bank_only);
}

#[test]
fn a_denial_of_an_own_slot_reaches_its_bank_only_on_postgres() {
    on_postgres(a_denial_of_an_own_slot_reaches_its_bank_only);
}

#[test]
fn a_denial_of_the_shared_slot_spares_a_bank_with_a_live_own_slot_on_sqlite() {
    on_sqlite(a_denial_of_the_shared_slot_spares_a_bank_with_a_live_own_slot);
}

#[test]
fn a_denial_of_the_shared_slot_spares_a_bank_with_a_live_own_slot_on_postgres() {
    on_postgres(a_denial_of_the_shared_slot_spares_a_bank_with_a_live_own_slot);
}

#[test]
fn an_unreadable_authority_clears_no_bank_on_sqlite() {
    on_sqlite(an_unreadable_authority_clears_no_bank);
}

#[test]
fn an_unreadable_authority_clears_no_bank_on_postgres() {
    on_postgres(an_unreadable_authority_clears_no_bank);
}

#[test]
fn a_carrier_reaches_the_slot_of_every_bank_it_covers_on_sqlite() {
    on_sqlite(a_carrier_reaches_the_slot_of_every_bank_it_covers);
}

#[test]
fn a_carrier_reaches_the_slot_of_every_bank_it_covers_on_postgres() {
    on_postgres(a_carrier_reaches_the_slot_of_every_bank_it_covers);
}
