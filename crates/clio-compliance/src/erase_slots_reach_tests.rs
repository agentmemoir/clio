// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that one confirmed erasure reaches its
//! confirmed banks, all of them and no other, on both backends.
//!
//! ## Owns
//! - A holder that was not confirmed, before the run and before a retry
//! - The banks that the denial of a shared slot lists
//! - The derived structures of every bank on a slot
//! - A run that stops after the shared key is destroyed
//!
//! ## Does not own
//! - The run over several slots, and the fixture (`erase_slots_tests`)
//! - Which slots a plan has (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when an erasure ends completed for a smaller bank set, or
//! when it leaves a confirmed bank out of its evidence.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::erasure_reconcile::{ErasureResume, ErasureRetryEnv, reconcile_erasure_actions};
use crate::erasure_step_probe::probe_erasure_steps;
use clio_write::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use clio_write::{MemForest, MemTreeMaint};
use std::sync::{Arc, Mutex};

fn names(banks: &[&str]) -> Vec<String> {
    banks.iter().map(|bank| (*bank).to_owned()).collect()
}

/// A third bank holds the subject and was not confirmed. The run is refused with
/// no intent and no denial, whether the banks have slots of their own or not.
fn a_holder_that_was_not_confirmed<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let slots = case.own_slots(banks);
    for bank in ["bank-a", "bank-b", "bank-new"] {
        case.write(bank).unwrap();
    }
    case.confirm(&banks);

    let sink = EraseVecSink::default();
    let refused = case.erase(&banks, &sink).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(erased(&sink), Vec::<String>::new());
    assert_eq!(case.denied(), Vec::new());
    assert_eq!(case.store.pending_actions().unwrap().len(), 0);
    for slot in &slots {
        assert!(!kms().dek_destroyed(slot).unwrap(), "{slot}");
    }
}

/// The same with every bank on the shared slot: the store refuses the erasure
/// before a denial, and keeps the key.
fn a_holder_on_the_shared_slot<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let items = ["bank-a", "bank-b", "bank-new"].map(|bank| (bank, case.write(bank).unwrap()));
    case.confirm(&banks);

    let refused = case.erase(&banks, &EraseVecSink::default()).unwrap_err();

    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(case.denied(), Vec::new());
    assert!(!kms().dek_destroyed(&case.subject).unwrap());
    for (bank, item) in items {
        assert!(case.store.get_memory_item(bank, &item).unwrap().is_some());
    }
}

/// A run stops at its second slot, and another bank gets a slot before the retry.
/// Neither the retry nor the restart pass ends the request, and both keep the
/// action pending.
fn a_new_holder_before_a_retry<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let [_, slot_b] = case.own_slots(banks);
    for bank in banks {
        case.write(bank).unwrap();
    }
    case.confirm(&banks);
    let name_slot = |slot: &str| {
        case.store.sql(&format!(
            "UPDATE subject_bank_keys SET slot = '{slot}' WHERE bank_id = 'bank-b'"
        ));
    };
    let first = AfterFirstSlot {
        seen: EraseVecSink::default(),
        step: &|| name_slot("another-slot"),
    };
    assert_eq!(case.erase(&banks, &first).unwrap().status, "PROCESSING");
    name_slot(&slot_b);
    case.own_slots(["bank-new"]);
    case.write("bank-new").unwrap();

    let sink = EraseVecSink::default();
    let retried = case.erase(&banks, &sink).unwrap_err();
    assert_eq!(retried.code, ErrorCode::Forbidden);

    let journal = case.journal();
    let env = ErasureRetryEnv {
        store: &case.store,
        peers: &case.store,
        journal_path: &journal,
        maint: None,
        actor: Actor::Harness,
        legal_basis: "GDPR_ART_17",
        salt: &SALT[..],
        timestamp: "2026-01-01T00:00:00Z",
        sink: &sink,
    };
    let report = reconcile_erasure_actions(&case.store, &case.store, &env, &|_| {
        Some(ErasureResume {
            subject_id: case.subject.clone(),
            live_banks: names(&banks),
        })
    })
    .unwrap();
    assert_eq!((report.settled.len(), report.pending.len()), (0, 1));
    assert_eq!(erased(&sink), Vec::<String>::new());
    assert!(!kms().dek_destroyed(&slot_b).unwrap());
}

/// Two banks on the shared slot: the denial covers both, and both lose the erased
/// leaf from their derived structures. So does a repeat that only refreshes.
fn every_bank_of_the_shared_slot<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let leaves = Arc::new(LeafIndex::new());
    let forest = Arc::new(Mutex::new(MemForest::new()));
    let maint = MemTreeMaint::new(forest, Arc::clone(&leaves));
    let items = banks.map(|bank| {
        let item = wiring_item(bank, &case.subject);
        case.store.create_memory_item(&item, "tester").unwrap();
        (bank, item)
    });
    let attach = || {
        for (bank, item) in &items {
            leaves.publish(item.clone());
            maint.on_leaf_attached(MaintenanceSignal::leaf_attached(&item.id, *bank));
            assert_ne!(maint.refresh_bank(bank), Vec::<String>::new());
        }
    };
    case.confirm(&banks);
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    let args = EraseArgs {
        maint: Some(&maint),
        ..case.args(&journal, &ctx, &sink)
    };
    let slots = probe_erasure_steps(&args, &names(&banks)).unwrap().slots;

    let runs: [&dyn Fn() -> EraseOutcome; 2] = [
        &|| crate::erase_slots::erase_banks(&args, &names(&banks)).unwrap(),
        &|| crate::erase_slots::refresh_banks(&args, &slots, &names(&banks)).unwrap(),
    ];
    for run in runs {
        attach();
        assert_eq!(run().status, "COMPLETED");
        for (bank, item) in &items {
            assert!(leaves.get(bank, &item.id).is_none(), "{bank}");
        }
    }

    let JournalState::Current(denials) = load_journal(&journal) else {
        panic!("the journal has the denial");
    };
    let hash = denials.denials[0].subject_hash.clone();
    for bank in banks {
        assert!(denials.denies_bank(&hash, Some(bank)), "{bank}");
    }
    assert!(!denials.denies_bank(&hash, Some("bank-new")));
}

/// An earlier run closed the shared slot and destroyed its key, and now the key
/// store does not have the key of the slot that is left. The run answers
/// unfinished work with the reason, not an error, and the steps show the loss. The
/// retry finishes.
fn a_stop_after_the_shared_key<S: Backend>(case: &Case<S>) {
    let slot = subject_bank_slot(kms().as_ref(), "bank-a", &case.subject).unwrap();
    case.store.sql(&format!(
        "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
         VALUES ('bank-a', '{}', '{slot}', 'unset', 't0')",
        case.subject
    ));
    kms().ensure_dek(&case.subject).unwrap();
    let mut lost = false;
    case.store
        .close_shared_slot(&case.subject, &names(&["bank-a"]), "t1", &mut lost)
        .unwrap();
    assert!(lost);
    case.confirm(&["bank-a"]);

    let sink = EraseVecSink::default();
    let stopped = case.erase(&["bank-a"], &sink).unwrap();

    assert_eq!(stopped.status, "PROCESSING");
    let reason = stopped.unfinished_reason.unwrap();
    assert!(reason.contains("this key store holds no key"), "{reason}");
    assert_eq!(case.denied(), Vec::new());
    assert_eq!(case.tombstones("bank-a"), 0);
    assert_eq!(case.store.pending_actions().unwrap().len(), 1);
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let journal = case.journal();
    let args = case.args(&journal, &ctx, &sink);
    let steps = probe_erasure_steps(&args, &names(&["bank-a"])).unwrap();
    assert!(steps.effect_seen(), "a denial would deny the lost key");

    kms().ensure_dek(&slot).unwrap();
    let retried = case.erase(&["bank-a"], &sink).unwrap();
    assert_eq!(retried.status, "COMPLETED");
    assert_eq!(case.tombstones("bank-a"), 1);
}

/// After the first slot is erased the store cannot read the steps of the second,
/// and then a retry cannot use the journal. Both answer unfinished work with the
/// reason, not an error, and the retry that can do both finishes.
fn a_failed_read_after_the_first_slot<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let [slot_a, slot_b] = case.own_slots(banks);
    for bank in banks {
        case.write(bank).unwrap();
    }
    case.confirm(&banks);
    let first = AfterFirstSlot {
        seen: EraseVecSink::default(),
        // A column, not the table: on PostgreSQL the test's search path also
        // holds `public`, where another table of the same name can answer.
        step: &|| {
            case.store
                .sql("ALTER TABLE compliance_tombstones RENAME COLUMN request_id TO unreadable");
        },
    };
    let stopped = case.erase(&banks, &first).unwrap();
    case.store
        .sql("ALTER TABLE compliance_tombstones RENAME COLUMN unreadable TO request_id");
    assert_eq!(stopped.status, "PROCESSING");
    assert!(stopped.unfinished_reason.is_some());
    assert_eq!(stopped.erased_banks, ["bank-a"]);
    assert!(kms().dek_destroyed(&slot_a).unwrap());
    assert!(!kms().dek_destroyed(&slot_b).unwrap());

    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let sink = EraseVecSink::default();
    let below_a_file = case.journal().join("journal.json");
    let args = case.args(&below_a_file, &ctx, &sink);
    let store = &case.store;
    let blocked =
        erase_confirmed_request(store, store, store, REQUEST, &args, &names(&banks)).unwrap();
    assert_eq!(blocked.status, "PROCESSING");
    assert!(blocked.unfinished_reason.is_some());
    assert_eq!(erased(&sink), Vec::<String>::new());

    let retried = case.erase(&banks, &sink).unwrap();
    assert_eq!(retried.status, "COMPLETED");
    assert_eq!(erased(&sink), ["bank-b"]);
}

#[test]
fn a_failed_read_after_the_first_slot_is_unfinished_work() {
    on_sqlite(a_failed_read_after_the_first_slot);
}

#[test]
fn postgres_a_failed_read_after_the_first_slot_is_unfinished_work() {
    on_postgres(a_failed_read_after_the_first_slot);
}

#[test]
fn a_holder_that_was_not_confirmed_refuses_the_run() {
    on_sqlite(a_holder_that_was_not_confirmed);
}

#[test]
fn postgres_a_holder_that_was_not_confirmed_refuses_the_run() {
    on_postgres(a_holder_that_was_not_confirmed);
}

#[test]
fn a_holder_on_the_shared_slot_refuses_the_erasure() {
    on_sqlite(a_holder_on_the_shared_slot);
}

#[test]
fn postgres_a_holder_on_the_shared_slot_refuses_the_erasure() {
    on_postgres(a_holder_on_the_shared_slot);
}

#[test]
fn a_new_holder_keeps_a_retry_pending() {
    on_sqlite(a_new_holder_before_a_retry);
}

#[test]
fn postgres_a_new_holder_keeps_a_retry_pending() {
    on_postgres(a_new_holder_before_a_retry);
}

#[test]
fn a_shared_erasure_reaches_every_confirmed_bank() {
    on_sqlite(every_bank_of_the_shared_slot);
}

#[test]
fn postgres_a_shared_erasure_reaches_every_confirmed_bank() {
    on_postgres(every_bank_of_the_shared_slot);
}

#[test]
fn a_stop_after_the_shared_key_is_unfinished_work() {
    on_sqlite(a_stop_after_the_shared_key);
}

#[test]
fn postgres_a_stop_after_the_shared_key_is_unfinished_work() {
    on_postgres(a_stop_after_the_shared_key);
}
