// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what an accepted denial carrier does to
//! the key slots of the banks it covers, and a redelivery with other content.
//!
//! ## Owns
//! - A live carrier that moves a covered bank off the shared slot
//! - A redelivered carrier with another shared-slot state or other banks
//!
//! ## Does not own
//! - Who a denial reaches (`denial_slot_tests`)
//! - The move itself (`clio_store::slot_move`)
//!
//! ## Boundary
//!
//! Changes to the effects of a carrier should normally require changes here.
//! Changes to who may present one should not.
//!
//! Keep this module focused on the effects of one denial carrier.

use super::REASON_CHANGED_CARRIER;
use crate::apply::{ApplyOutcome, ApplyResult, apply_mutation_guarded};
use crate::bank_marker_fixtures::{Node, OwnRow, on_postgres, on_sqlite};
use crate::copy_owner_fixtures::{STAMP, Subject};
use crate::credential_fixtures::unique_name;
use crate::denial::{DenialCarrier, denial_mutation};
use crate::denial_fixtures::FakeDenial;
use clio_store::DeadLetterStatus;
use clio_types::ErrorCode;

/// Apply the carrier `request` of `banks` for `subject`.
fn deliver(
    node: &Node<'_>,
    denial: &FakeDenial,
    request: &str,
    subject: &str,
    banks: &[&str],
    shared_slot_live: bool,
) -> ApplyResult {
    let carrier = DenialCarrier {
        shared_slot_live,
        ..DenialCarrier::new(request, banks)
    };
    let m = denial_mutation(banks[0], subject, &carrier, "dev-a", STAMP);
    let envelope = serde_json::to_string(&m).expect("envelope");
    apply_mutation_guarded(&node.engine(), Some(denial), &m, &envelope).expect("apply")
}

fn readable(node: &Node<'_>, subject: &Subject) -> bool {
    match node
        .store
        .get_memory_item(&subject.bank, &subject.name("source"))
    {
        Ok(item) => item.is_some(),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::ErasedSubject);
            false
        }
    }
}

/// After the carrier of one bank, the key of that bank can be destroyed
/// alone: the other bank on the shared slot keeps its values.
fn a_live_carrier_gives_a_covered_bank_a_slot_of_its_own(node: &Node<'_>) {
    let subject = unique_name("subject");
    let covered = node.bank(&subject, OwnRow::None);
    let other = node.bank(&subject, OwnRow::None);
    let slot = |bank: &Subject| {
        node.sync
            .subject_seal_slot(&bank.bank, &subject)
            .expect("slot")
    };
    assert_eq!([slot(&covered), slot(&other)], [subject.as_str(); 2]);

    let denial = FakeDenial::new("fp-1");
    let empty = unique_name("empty");
    let result = deliver(
        node,
        &denial,
        "req-1",
        &subject,
        &[&covered.bank, &empty],
        true,
    );

    assert_eq!(result.outcome, ApplyOutcome::Applied);
    assert_ne!(slot(&covered), subject);
    assert_eq!(slot(&other), subject);
    assert!(readable(node, &covered) && readable(node, &other));

    node.destroy_key(&slot(&covered));
    assert!(!readable(node, &covered));
    assert!(readable(node, &other));
}

/// A carrier that says the shared slot is destroyed moves nothing.
fn a_carrier_of_the_shared_slot_moves_no_bank(node: &Node<'_>) {
    let subject = unique_name("subject");
    let covered = node.bank(&subject, OwnRow::None);
    let denial = FakeDenial::new("fp-1");
    deliver(node, &denial, "req-1", &subject, &[&covered.bank], false);
    let slot = node
        .sync
        .subject_seal_slot(&covered.bank, &subject)
        .expect("slot");
    assert_eq!(slot, subject);
}

/// The first delivery of a request fixes its banks and its shared-slot state.
/// A retry with other content records nothing, whichever came first.
fn a_retry_with_other_content_is_refused(node: &Node<'_>) {
    for (first_live, retry_live, more_banks) in [
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let subject = unique_name("subject");
        let covered = node.bank(&subject, OwnRow::Live);
        let added = unique_name("added");
        let denial = FakeDenial::new("fp-1");
        let request = unique_name("request");
        let first = [covered.bank.as_str()];
        let retry = if more_banks {
            vec![first[0], &added]
        } else {
            first.to_vec()
        };
        let send = |banks: &[&str], live| deliver(node, &denial, &request, &subject, banks, live);

        let proof = send(&first, first_live).denial_proof.expect("proof");
        let before = denial.generation();
        assert_eq!(
            send(&first, first_live).denial_proof.expect("same proof"),
            proof
        );

        let refused = send(&retry, retry_live);
        assert!(refused.denial_proof.is_none());
        assert!(matches!(refused.outcome, ApplyOutcome::DeadLettered { .. }));
        assert_eq!(denial.generation(), before, "nothing more is denied");
        let letters = node
            .sync
            .dead_letter_list(&covered.bank, DeadLetterStatus::Open, 50)
            .expect("dead letters");
        assert_eq!(letters.len(), 1);
        assert_eq!(letters[0].reason_code, REASON_CHANGED_CARRIER);

        node.sync
            .dead_letter_ack_skip(&covered.bank, &letters[0].sync_mutation_id, STAMP)
            .expect("skip");
        let skipped = send(&retry, retry_live);
        assert_eq!(skipped.outcome, ApplyOutcome::Duplicate);
        assert!(skipped.denial_proof.is_none());
        assert_eq!(denial.generation(), before);
    }
}

#[test]
fn a_live_carrier_gives_a_covered_bank_a_slot_of_its_own_on_sqlite() {
    on_sqlite(a_live_carrier_gives_a_covered_bank_a_slot_of_its_own);
}

#[test]
fn a_live_carrier_gives_a_covered_bank_a_slot_of_its_own_on_postgres() {
    on_postgres(a_live_carrier_gives_a_covered_bank_a_slot_of_its_own);
}

#[test]
fn a_carrier_of_the_shared_slot_moves_no_bank_on_sqlite() {
    on_sqlite(a_carrier_of_the_shared_slot_moves_no_bank);
}

#[test]
fn a_carrier_of_the_shared_slot_moves_no_bank_on_postgres() {
    on_postgres(a_carrier_of_the_shared_slot_moves_no_bank);
}

#[test]
fn a_retry_with_other_content_is_refused_on_sqlite() {
    on_sqlite(a_retry_with_other_content_is_refused);
}

#[test]
fn a_retry_with_other_content_is_refused_on_postgres() {
    on_postgres(a_retry_with_other_content_is_refused);
}
