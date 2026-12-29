// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which slots one erasure destroys and
//! that the shared slot is closed before the slots of single banks, on both
//! backends.
//!
//! ## Owns
//! - One slot, or every slot when the covered banks hold them all
//! - The closed shared slot: no first write, no live key, no plan to close again
//! - The refusals when a holder is not covered or the slot is not the denied one
//!
//! ## Does not own
//! - The run over the slots of a plan (`clio-compliance`)
//! - The Postgres run of these scenarios (`postgres_erase/slot_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when one request reaches other slots than the plan says.
//!
//! Test-only. Never compiled into production builds.

use super::{DeniedSlot, ErasurePlan, plan};
use crate::compliance_store::{SubjectBankSlot, SubjectEraseSpec};
use crate::erase_test_support::{local_kms, on_shared_slot, spec, unique};
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::{EraseStore, Open};
use crate::subject_slot::subject_slot_fixtures::{give_own_key, semantic, shared_refs};
use clio_types::ErrorCode;

fn names(banks: &[&str]) -> Vec<String> {
    banks.iter().map(|bank| (*bank).to_owned()).collect()
}

fn held(bank: &str, slot: &str) -> SubjectBankSlot {
    SubjectBankSlot {
        bank_id: bank.into(),
        slot: slot.into(),
    }
}

#[test]
fn a_plan_has_every_slot_only_when_every_holder_is_covered() {
    let own = [held("b", "slot-b"), held("c", "slot-c")];
    let holders = [held("a", "s"), held("b", "slot-b"), held("c", "slot-c")];
    let of = |banks: &[&str]| plan(banks[0], "s", &names(banks), &holders, &own);

    let every = of(&["b", "a", "c"]).unwrap();
    assert!(every.close_shared);
    assert_eq!(every.slots, holders, "the shared slot goes first");
    assert_eq!(of(&["b"]).unwrap(), ErasurePlan::one("b", "slot-b"));
    assert_eq!(of(&["a"]).unwrap(), ErasurePlan::one("a", "s"));
    // One slot would leave a covered bank out.
    for banks in [["b", "a"], ["a", "b"], ["b", "c"]] {
        assert_eq!(of(&banks).unwrap_err().code, ErrorCode::Forbidden);
    }

    // Bank "a" has a slot of its own and still a copy under the shared one, and a
    // bank outside the request holds the subject. No slot covers both banks, so
    // the request is refused until it covers every holder.
    let copy = [
        held("a", "s"),
        held("a", "slot-a"),
        held("b", "s"),
        held("c", "s"),
    ];
    let own = [held("a", "slot-a")];
    let of = |banks: &[&str]| plan("b", "s", &names(banks), &copy, &own);
    assert_eq!(of(&["a", "b"]).unwrap_err().code, ErrorCode::Forbidden);
    let every = of(&["a", "b", "c"]).unwrap();
    assert!(every.close_shared);
    assert_eq!(every.slots, [held("b", "s"), held("a", "slot-a")]);

    let shared = [held("a", "s"), held("b", "s")];
    let one = plan("b", "s", &names(&["a", "b"]), &shared, &[]).unwrap();
    assert_eq!(one, ErasurePlan::one("b", "s"), "one slot needs no close");
}

/// Two banks with a slot each. The key store also holds the shared slot, which
/// no row records. Closing destroys that key and refuses the first write of a
/// new bank, and both banks keep their own keys.
pub(crate) fn closing_the_shared_slot<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    for bank in ["bank-a", "bank-b"] {
        give_own_key(&store, bank, &subject);
    }
    // The second bank has a key row and nothing else.
    store
        .create_memory_item(&semantic("bank-a", &subject, "item"), "agent")
        .unwrap();
    store.keys().ensure_dek(&subject).unwrap();
    let banks = names(&["bank-a", "bank-b"]);
    let planned = || store.erasure_plan("bank-a", &subject, &banks).unwrap();
    assert!(planned().close_shared);
    let slots = planned().slots;
    let of: Vec<&str> = slots.iter().map(|held| held.bank_id.as_str()).collect();
    assert_eq!(of, ["bank-a", "bank-b"]);

    let mut lost = false;
    store
        .close_shared_slot(&subject, &banks, "t1", &mut lost)
        .unwrap();

    assert!(lost, "the caller knows of the lost key");
    assert!(planned().shared_destroyed);
    assert!(store.keys().dek_destroyed(&subject).unwrap());
    assert_eq!(shared_refs(&store, &subject), ["shredded"]);
    let first = store.create_memory_item(&semantic("bank-new", &subject, "item"), "agent");
    assert_eq!(first.unwrap_err().code, ErrorCode::ErasedSubject);
    let item = store.get_memory_item("bank-a", "bank-a-item").unwrap();
    assert!(item.is_some(), "a slot of one bank stays open");
    assert!(!planned().close_shared, "the slot is closed once");
    assert_eq!(planned().slots, slots);

    // The shared key was never held here: the close still refuses the write.
    let store = open(local_kms());
    give_own_key(&store, "bank-a", &subject);
    let banks = names(&["bank-a"]);
    store
        .close_shared_slot(&subject, &banks, "t1", &mut lost)
        .unwrap();
    let first = store.create_memory_item(&semantic("bank-new", &subject, "item"), "agent");
    assert_eq!(first.unwrap_err().code, ErrorCode::ErasedSubject);
}

/// A bank that started to hold the subject after the plan refuses the close, and
/// a slot other than the denied one, or a bank on the slot that was not confirmed,
/// refuses the erasure, and the check before it. So does a reserved slot name.
/// None changes a row.
pub(crate) fn a_changed_holder_is_refused<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let own = give_own_key(&store, "bank-a", &subject);
    store.sql(&on_shared_slot(&["bank-b", "bank-new"], &subject));
    for bank in ["bank-a", "bank-b", "bank-new"] {
        let item = semantic(bank, &subject, "item");
        store.create_memory_item(&item, "agent").unwrap();
    }
    let rows = ["bank-a", "bank-b", "bank-new"].map(|bank| store.bank_rows(bank));

    let mut lost = false;
    let closed = store.close_shared_slot(&subject, &names(&["bank-a"]), "t1", &mut lost);
    assert_eq!(closed.unwrap_err().code, ErrorCode::Forbidden);
    let reserved = store.close_shared_slot(&own, &names(&["bank-a"]), "t1", &mut lost);
    assert_eq!(reserved.unwrap_err().code, ErrorCode::InvalidArgument);
    assert!(!lost);
    let confirmed = names(&["bank-a", "bank-b"]);
    let uncovered = store.erase_subject(&SubjectEraseSpec {
        banks: Some(&confirmed),
        ..spec("bank-b", &subject, "request")
    });
    assert_eq!(uncovered.unwrap_err().code, ErrorCode::Forbidden);
    let asked = |slot: &str, banks| store.check_erasure(&subject, slot, banks);
    let unasked = asked(&subject, Some(&confirmed)).unwrap_err();
    assert_eq!(
        unasked.code,
        ErrorCode::Forbidden,
        "asked before the erasure"
    );
    asked(&subject, None).unwrap();
    asked(&own, Some(&confirmed)).unwrap();
    let reserved = store.check_erasure(&own, &own, None).unwrap_err();
    assert_eq!(reserved.code, ErrorCode::InvalidArgument);
    let erased = store.erase_subject(&SubjectEraseSpec {
        slot: Some(DeniedSlot {
            slot: &subject,
            value_banks: &confirmed,
        }),
        ..spec("bank-a", &subject, "request")
    });
    assert_eq!(erased.unwrap_err().code, ErrorCode::Forbidden);

    let after = ["bank-a", "bank-b", "bank-new"].map(|bank| store.bank_rows(bank));
    assert_eq!(after, rows);
    assert!(!store.keys().dek_destroyed(&subject).unwrap());
}

#[test]
fn a_closed_shared_slot_takes_no_first_write() {
    closing_the_shared_slot(&|kms| SqliteStore::open_in_memory(kms).unwrap());
}

#[test]
fn a_new_holder_or_a_changed_slot_is_refused() {
    a_changed_holder_is_refused(&|kms| SqliteStore::open_in_memory(kms).unwrap());
}
