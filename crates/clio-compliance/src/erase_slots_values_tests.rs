// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving when an erasure takes the persona
//! rows of a bank whose subject owns nothing there, on both backends.
//!
//! ## Owns
//! - A request with the flag and one without it
//! - A retry of each, with the other choice
//! - The marker a restore compares, recorded by every run
//!
//! ## Does not own
//! - The fixture and the run over several slots (`erase_slots_tests`)
//! - The attribute values and copies one purge takes (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when an unknown subject loses rows of a bank without the flag, or
//! when a retry does something else than its first run.
//!
//! Test-only. Never compiled into production builds.

use super::erase_slots_check_tests::persona;
use super::*;
use crate::bank_value_denial::{erased_bank_values_hash, record_choice};
use clio_store::{PersonaStore, VALUES_KEPT};

/// How many persona rows `bank` holds.
fn rows<S: PersonaStore>(case: &Case<S>, bank: &str) -> usize {
    case.store.get_persona_document(bank).unwrap().stable.len()
}

/// The generation of the last marker of `bank`: the position of its entry.
fn marked<S: Backend>(case: &Case<S>, bank: &str) -> Option<usize> {
    let JournalState::Current(journal) = load_journal(&case.journal()) else {
        return None;
    };
    let hash = erased_bank_values_hash(&SALT[..], bank);
    let last = journal.denials.iter().rposition(|d| d.subject_hash == hash);
    last.map(|index| index + 1)
}

/// The subject owns nothing in bank-a. Without the flag the rows stay and stay
/// writable, and the answer names the flag. With it they go, and a retry without it
/// ends the same way.
fn an_unknown_subject<S: Backend + PersonaStore>(case: &Case<S>) {
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    let run = |allow_unknown_subject| {
        erase_request(&EraseArgs {
            allow_unknown_subject,
            ..case.args(&journal, &ctx, &sink)
        })
    };
    let write = |key| {
        case.store
            .put_stable_entry(&persona("bank-a", key), "tester")
    };
    write("before").unwrap();

    let refused = run(false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    assert!(refused.message.contains(VALUES_KEPT), "{refused}");
    assert!(!journal.exists());
    write("after").unwrap();
    assert_eq!(rows(case, "bank-a"), 2);

    let outcome = run(true).unwrap();
    assert_eq!(outcome.status, "COMPLETED");
    assert_eq!(outcome.bank_values_kept, None);
    assert_eq!(rows(case, "bank-a"), 0);
    assert_eq!(write("late").unwrap_err().code, ErrorCode::ErasedSubject);
    let first = marked(case, "bank-a").unwrap();

    assert_eq!(run(false).unwrap().status, "COMPLETED");
    assert!(marked(case, "bank-a").unwrap() > first, "a newer marker");
}

/// The first run of a request with the flag stops after it recorded its choice. A
/// retry without the flag erases the rows.
fn a_stopped_first_run<S: Backend + PersonaStore>(case: &Case<S>) {
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    let entry = persona("bank-a", "before");
    case.store.put_stable_entry(&entry, "tester").unwrap();
    let flagged = EraseArgs {
        allow_unknown_subject: true,
        ..case.args(&journal, &ctx, &sink)
    };
    record_choice(&flagged, None, false).unwrap();

    let outcome = erase_request(&case.args(&journal, &ctx, &sink)).unwrap();

    assert_eq!(outcome.status, "COMPLETED");
    assert_eq!(rows(case, "bank-a"), 0);
}

/// A request of bank-a whose subject only bank-b holds. The rows of bank-b go and
/// those of bank-a stay, also when the retry has the flag. A new request takes them.
fn a_subject_of_another_bank<S: Backend + PersonaStore>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    for bank in banks {
        let entry = persona(bank, "before");
        case.store.put_stable_entry(&entry, "tester").unwrap();
    }
    case.write("bank-b").unwrap();
    case.confirm(&banks);
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    let live = banks.map(str::to_owned);
    let run = |allow_unknown_subject| {
        let args = EraseArgs {
            allow_unknown_subject,
            ..case.args(&journal, &ctx, &sink)
        };
        let store = &case.store;
        erase_confirmed_request(store, store, store, REQUEST, &args, &live).unwrap()
    };

    for flag in [false, true] {
        let outcome = run(flag);
        assert_eq!(outcome.status, "COMPLETED", "flag: {flag}");
        assert_eq!(
            outcome.bank_values_kept.as_deref(),
            Some(VALUES_KEPT),
            "flag: {flag}"
        );
        assert_eq!(banks.map(|bank| rows(case, bank)), [1, 0], "flag: {flag}");
    }
    assert_eq!(marked(case, "bank-a"), None);
    assert!(marked(case, "bank-b").is_some());

    let fresh = EraseArgs {
        request_id: "another-request",
        allow_unknown_subject: true,
        ..case.args(&journal, &ctx, &sink)
    };
    assert_eq!(erase_request(&fresh).unwrap().bank_values_kept, None);
    assert_eq!(rows(case, "bank-a"), 0);
}

#[test]
fn an_unknown_subject_takes_bank_rows_only_with_the_flag() {
    on_sqlite(an_unknown_subject);
}

#[test]
fn postgres_an_unknown_subject_takes_bank_rows_only_with_the_flag() {
    on_postgres(an_unknown_subject);
}

#[test]
fn a_retry_ends_a_stopped_run_that_had_the_flag() {
    on_sqlite(a_stopped_first_run);
}

#[test]
fn postgres_a_retry_ends_a_stopped_run_that_had_the_flag() {
    on_postgres(a_stopped_first_run);
}

#[test]
fn a_retry_with_the_flag_keeps_what_the_first_run_kept() {
    on_sqlite(a_subject_of_another_bank);
}

#[test]
fn postgres_a_retry_with_the_flag_keeps_what_the_first_run_kept() {
    on_postgres(a_subject_of_another_bank);
}
