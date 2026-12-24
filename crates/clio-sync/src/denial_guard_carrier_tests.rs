// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the denial one carrier records: which pulls it refuses
//! afterwards, and which carriers are refused before anything is recorded.
//!
//! ## Owns
//! - The pull refusal for each bank a recorded carrier covers
//! - The refusal of a credential that cannot reach a covered bank
//! - The refusal of an authority that reports no salt fingerprint
//! - What a pulled carrier needs before it is recorded: a peer the operator trusts
//!
//! ## Does not own
//! - The sealed subject guard (`denial_guard_sealed_tests`)
//! - The routes that apply a carrier (`server_push_denial_tests`)
//!
//! ## Boundary
//!
//! Changes to what a carrier records, or to who may record it, should normally
//! require changes here. Changes to the wire carrier should not.
//!
//! Keep this module focused on the record one carrier makes.

use crate::bank_marker_fixtures::{Node, OwnRow, on_postgres, on_sqlite};
use crate::copy_owner_fixtures::STAMP;
use crate::credential_fixtures::secret;
use crate::denial::{DenialCarrier, denial_mutation};
use crate::denial_carrier::record_carrier_proof;
use crate::denial_fixtures::FakeDenial;
use crate::denial_guard::{
    CarrierAuthority, PullCarrierAuthority, apply_pulled_row, carrier_refusal, pull_refusal,
};
use crate::protocol::{
    ENTITY_KIND_ITEM, REASON_UNAUTHORIZED_ACTOR, REASON_UNAUTHORIZED_BANK, SyncMutation,
};
use clio_types::ErrorCode;

const SUBJECT: &str = "subject-denied";

/// A credential that reaches `bank` only.
struct OneBank {
    may_record: bool,
    bank: &'static str,
}

impl CarrierAuthority for OneBank {
    fn may_record_denial(&self) -> bool {
        self.may_record
    }

    fn bank_authorized(&self, bank: &str) -> bool {
        bank == self.bank
    }
}

/// A carrier over two banks and the mutation it travels as.
fn carrier() -> (DenialCarrier, SyncMutation) {
    let carrier = DenialCarrier::new("request-1", &["bank-a", "bank-b"]);
    let m = denial_mutation(
        "bank-a",
        SUBJECT,
        &carrier,
        "device-a",
        "2026-01-01T00:00:00Z",
    );
    (carrier, m)
}

#[test]
fn a_recorded_carrier_refuses_the_pull_of_every_covered_bank() {
    let authority = FakeDenial::new("carrier-fingerprint");
    let (carrier, m) = carrier();
    record_carrier_proof(authority.as_ref(), "peer-a", &m, &carrier).expect("record the carrier");

    for bank in ["bank-a", "bank-b"] {
        let refusal = pull_refusal(Some(authority.as_ref()), bank).expect_err("a covered bank");
        assert_eq!(refusal.code, ErrorCode::ErasedSubject, "{bank}");
    }
    pull_refusal(Some(authority.as_ref()), "bank-c").expect("an uncovered bank is served");

    authority.damage();
    let refusal = pull_refusal(Some(authority.as_ref()), "bank-c").expect_err("no authority");
    assert_eq!(refusal.code, ErrorCode::ConfigCorrupt);
}

#[test]
fn a_credential_is_refused_for_its_actor_or_for_a_bank_it_cannot_reach() {
    let (carrier, _) = carrier();
    let reason = |may_record, bank| {
        carrier_refusal(Some(&OneBank { may_record, bank }), &carrier).expect("a refusal")
    };

    assert_eq!(reason(false, "bank-a").0, REASON_UNAUTHORIZED_ACTOR);
    let (code, detail) = reason(true, "bank-a");
    assert_eq!(code, REASON_UNAUTHORIZED_BANK);
    assert!(detail.contains("bank-b"), "names the bank: {detail}");
}

#[test]
fn an_authority_without_a_fingerprint_records_nothing() {
    let authority = FakeDenial::new(" ");
    let (carrier, m) = carrier();
    let refusal = record_carrier_proof(authority.as_ref(), "peer-a", &m, &carrier)
        .expect_err("no fingerprint to bind the proof to");
    assert_eq!(refusal.code, ErrorCode::ConfigCorrupt);
    assert_eq!(authority.generation(), 0, "nothing was recorded");
}

/// A pulled carrier stops the pull and records nothing until the operator trusts
/// the peer. Once it is recorded, a pulled change of its subject stops the pull.
fn a_pulled_carrier_needs_a_trusted_peer(node: &Node<'_>) {
    let subject = secret("subject");
    let covered = node.bank(&subject, OwnRow::Live);
    let bank = covered.bank.as_str();
    let carrier = DenialCarrier::new("request-1", &[bank]);
    let carrier = denial_mutation(bank, &subject, &carrier, "device-a", STAMP);
    let denial = FakeDenial::new("pull-fingerprint");
    let stops = |trusted, m: &SyncMutation| {
        let peer = PullCarrierAuthority::new(trusted);
        let envelope = serde_json::to_string(m).expect("envelope");
        apply_pulled_row(
            &node.engine(),
            Some(denial.as_ref()),
            &peer,
            bank,
            m,
            &envelope,
        )
        .expect("pulled row")
    };

    assert!(stops(false, &carrier));
    assert_eq!(denial.generation(), 0, "nothing was recorded");
    assert!(!stops(true, &carrier));
    assert!(denial.generation() > 0);
    assert!(stops(true, &covered.change(ENTITY_KIND_ITEM)));
}

#[test]
fn a_pulled_carrier_needs_a_trusted_peer_on_sqlite() {
    on_sqlite(a_pulled_carrier_needs_a_trusted_peer);
}

#[test]
fn a_pulled_carrier_needs_a_trusted_peer_on_postgres() {
    on_postgres(a_pulled_carrier_needs_a_trusted_peer);
}
