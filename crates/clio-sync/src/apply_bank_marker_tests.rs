// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests that a remote change uses the key row
//! of the bank it is written for, and meets its erased marker, on both backends.
//!
//! ## Owns
//! - Every kind of change that names a subject, and an item close and discard
//! - The key of a bank whose first record of the subject comes from a peer
//! - What a dead letter keeps, and a dead letter that is delivered again
//!
//! ## Does not own
//! - The key rows (`bank_marker_fixtures`)
//! - Denials of a key slot (`denial_slot_tests`)
//!
//! ## Boundary
//!
//! A new apply effect on subject data should normally add a change here.
//!
//! Test-only. Never compiled into production builds.

use super::apply_dead_letter::ERASED_ENVELOPE;
use super::{ApplyOutcome, quarantine};
use crate::bank_marker_fixtures::{Node, OwnRow, on_postgres, on_sqlite};
use crate::copy_owner_fixtures::Subject;
use crate::credential_fixtures::unique_name;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK,
    ENTITY_KIND_TRIPLE, OP_ARCHIVE, OP_DISCARD, OP_INVALIDATE, REASON_ERASED_SUBJECT,
    REASON_UNAUTHORIZED_BANK, SyncMutation,
};

/// Every change that is refused for an erased subject.
fn changes(subject: &Subject) -> Vec<SyncMutation> {
    let mut changes: Vec<SyncMutation> = [
        ENTITY_KIND_ITEM,
        ENTITY_KIND_BELIEF,
        ENTITY_KIND_TASK,
        ENTITY_KIND_FAILURE,
        ENTITY_KIND_ASSOC,
        ENTITY_KIND_TRIPLE,
    ]
    .map(|kind| subject.change(kind))
    .into();
    for (op, id) in [(OP_INVALIDATE, "source"), (OP_DISCARD, "target")] {
        let mut close = subject.change(ENTITY_KIND_ITEM);
        close.sync_mutation_id = subject.name(op);
        close.entity_id = subject.name(id);
        close.op = op.into();
        changes.push(close);
    }
    changes
}

fn refused_as_erased() -> ApplyOutcome {
    ApplyOutcome::DeadLettered {
        reason_code: REASON_ERASED_SUBJECT.into(),
    }
}

fn assert_refused(node: &Node<'_>, erased: &Subject) {
    let changes = changes(erased);
    for change in &changes {
        let case = format!("{} {}", change.entity_kind, change.op);
        assert_eq!(node.apply(change), refused_as_erased(), "{case}");
    }
    let kept = node.dead_letters(&erased.bank);
    assert_eq!(kept, vec![ERASED_ENVELOPE; changes.len()]);
}

fn assert_applied(node: &Node<'_>, live: &Subject) {
    for change in changes(live) {
        let case = format!("{} {}", change.entity_kind, change.op);
        assert_eq!(node.apply(&change), ApplyOutcome::Applied, "{case}");
    }
}

/// The first record of a subject in a bank comes from a peer, while another bank
/// holds the subject under the shared slot. Each bank keeps to its slot.
fn a_first_change_gets_the_slot_of_its_bank(node: &Node<'_>) {
    let shared = node.bank(&unique_name("subject"), OwnRow::None);
    for kind in [ENTITY_KIND_ITEM, ENTITY_KIND_BELIEF] {
        let new = Subject {
            bank: unique_name("bank"),
            id: shared.id.clone(),
            marker: unique_name("marker"),
        };
        assert_eq!(node.apply(&new.change(kind)), ApplyOutcome::Applied);
        let slot = |bank: &str| node.sync.subject_seal_slot(bank, &shared.id).expect("slot");
        assert_ne!(slot(&new.bank), shared.id, "{kind}");
        assert_eq!(slot(&shared.bank), shared.id, "{kind}");
    }
}

fn an_erased_own_row_refuses_the_changes_of_its_bank(node: &Node<'_>) {
    let subject = unique_name("subject");
    let erased = node.bank(&subject, OwnRow::Erased);
    let live = node.bank(&subject, OwnRow::Live);
    let shared = node.bank(&subject, OwnRow::None);
    assert_refused(node, &erased);
    assert_applied(node, &live);
    assert_applied(node, &shared);
}

fn an_erased_shared_row_refuses_the_banks_without_their_own(node: &Node<'_>) {
    let subject = unique_name("subject");
    let live = node.bank(&subject, OwnRow::Live);
    let shared = node.bank(&subject, OwnRow::None);
    node.erase_shared_row(&subject);
    assert_refused(node, &shared);
    assert_applied(node, &live);
}

/// The change is refused for a reason of its own, before any erasure probe.
fn a_change_refused_for_another_reason_keeps_no_erased_content(node: &Node<'_>) {
    let subject = unique_name("subject");
    let erased = node.bank(&subject, OwnRow::Erased);
    let live = node.bank(&subject, OwnRow::Live);
    for bank in [&erased, &live] {
        let mut change = bank.change(ENTITY_KIND_ITEM);
        change.op = OP_ARCHIVE.into();
        assert_ne!(node.apply(&change), ApplyOutcome::Applied);
        assert_ne!(node.apply(&change), refused_as_erased());
    }
    assert_eq!(node.dead_letters(&erased.bank), [ERASED_ENVELOPE]);
    let kept = node.dead_letters(&live.bank);
    assert!(kept[0].contains(&live.marker), "{kept:?}");
}

/// A change for a bank its sender may not write is kept in another bank. An
/// erasure in either one drops its content.
fn a_change_kept_in_another_bank_meets_the_markers_of_both(node: &Node<'_>) {
    let subject = unique_name("subject");
    let erased = node.bank(&subject, OwnRow::Erased);
    let live = node.bank(&subject, OwnRow::Live);
    let other = node.bank(&subject, OwnRow::Live);
    for (written_for, kept_in, dropped) in [
        (&erased, &live, true),
        (&live, &erased, true),
        (&live, &other, false),
    ] {
        let mut change = written_for.change(ENTITY_KIND_ITEM);
        change.sync_mutation_id = unique_name("change");
        let envelope = serde_json::to_string(&change).expect("envelope");
        let reason = REASON_UNAUTHORIZED_BANK;
        quarantine(
            &node.engine(),
            &kept_in.bank,
            &change,
            &envelope,
            reason,
            "",
        )
        .expect("quarantine");
        let kept = node.dead_letters(&kept_in.bank);
        let expected = if dropped { ERASED_ENVELOPE } else { &envelope };
        assert_eq!(kept, [expected]);
    }
}

/// A damaged delivery is kept as a dead letter, and the sender delivers the
/// change again after the subject was erased in its bank.
fn a_dead_letter_delivered_again_is_refused_after_the_erasure(node: &Node<'_>) {
    let subject = unique_name("subject");
    for erased in [true, false] {
        let bank = node.bank(&subject, OwnRow::Live);
        for mut damaged in changes(&bank) {
            damaged.op = OP_ARCHIVE.into();
            let first = node.apply(&damaged);
            assert!(matches!(first, ApplyOutcome::DeadLettered { .. }));
            assert_ne!(first, refused_as_erased());
        }
        let kept = node.dead_letters(&bank.bank);
        assert!(kept.iter().all(|kept| kept.contains(&bank.marker)));
        if erased {
            node.erase_own_row(&bank);
            assert_refused(node, &bank);
        } else {
            assert_applied(node, &bank);
        }
    }
}

#[test]
fn a_first_change_gets_the_slot_of_its_bank_on_sqlite() {
    on_sqlite(a_first_change_gets_the_slot_of_its_bank);
}

#[test]
fn a_first_change_gets_the_slot_of_its_bank_on_postgres() {
    on_postgres(a_first_change_gets_the_slot_of_its_bank);
}

#[test]
fn an_erased_own_row_refuses_every_change_of_its_bank_only_on_sqlite() {
    on_sqlite(an_erased_own_row_refuses_the_changes_of_its_bank);
}

#[test]
fn an_erased_own_row_refuses_every_change_of_its_bank_only_on_postgres() {
    on_postgres(an_erased_own_row_refuses_the_changes_of_its_bank);
}

#[test]
fn an_erased_shared_row_spares_a_bank_with_its_own_live_row_on_sqlite() {
    on_sqlite(an_erased_shared_row_refuses_the_banks_without_their_own);
}

#[test]
fn an_erased_shared_row_spares_a_bank_with_its_own_live_row_on_postgres() {
    on_postgres(an_erased_shared_row_refuses_the_banks_without_their_own);
}

#[test]
fn a_change_refused_for_another_reason_keeps_no_erased_content_on_sqlite() {
    on_sqlite(a_change_refused_for_another_reason_keeps_no_erased_content);
}

#[test]
fn a_change_refused_for_another_reason_keeps_no_erased_content_on_postgres() {
    on_postgres(a_change_refused_for_another_reason_keeps_no_erased_content);
}

#[test]
fn a_change_kept_in_another_bank_meets_the_markers_of_both_on_sqlite() {
    on_sqlite(a_change_kept_in_another_bank_meets_the_markers_of_both);
}

#[test]
fn a_change_kept_in_another_bank_meets_the_markers_of_both_on_postgres() {
    on_postgres(a_change_kept_in_another_bank_meets_the_markers_of_both);
}

#[test]
fn a_dead_letter_delivered_again_is_refused_after_the_erasure_on_sqlite() {
    on_sqlite(a_dead_letter_delivered_again_is_refused_after_the_erasure);
}

#[test]
fn a_dead_letter_delivered_again_is_refused_after_the_erasure_on_postgres() {
    on_postgres(a_dead_letter_delivered_again_is_refused_after_the_erasure);
}
