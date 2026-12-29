// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which marker of the erasure
//! journal stands for which bank and which request.
//!
//! ## Owns
//! - The marker of a bank, by bank and by salt
//! - The recorded choice of a request, by bank, subject and request id
//!
//! ## Does not own
//! - What an erasure does with a choice (`erase_slots_values_tests`)
//!
//! ## Boundary
//!
//! Tests here break when two banks, or two requests, share a marker.
//!
//! Test-only. Never compiled into production builds.

use super::{erased_bank_values_hash, record_choice, recorded_choice};
use crate::erase::{EraseArgs, EraseVecSink};
use crate::inventory_fixture::FixtureDir;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::kms;
use crate::test_unique::unique;
use clio_store::SqliteStore;
use clio_types::{Actor, Bank, OpContext};

// A fresh salt per process: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

#[test]
fn the_marker_of_a_bank_differs_by_bank_and_by_salt() {
    let other = SALT.map(|byte| byte ^ 1);
    let marker = erased_bank_values_hash(&SALT[..], "bank-a");
    assert_eq!(marker, erased_bank_values_hash(&SALT[..], "bank-a"));
    assert_ne!(marker, erased_bank_values_hash(&SALT[..], "bank-b"));
    assert_ne!(marker, erased_bank_values_hash(&other, "bank-a"));
    assert!(!marker.contains("bank-a"));
}

#[test]
fn the_first_choice_of_a_request_is_the_one_a_later_run_reads() {
    let store = SqliteStore::open_in_memory(kms()).unwrap();
    let dir = FixtureDir::create(&unique("bank-value-denial"));
    let journal = dir.path().join("erasure-journal.json");
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let sink = EraseVecSink::default();
    let args = |request_id, allow_unknown_subject| EraseArgs {
        store: &store,
        journal_path: &journal,
        maint: None,
        ctx: &ctx,
        subject_id: "subject",
        legal_basis: "GDPR_ART_17",
        request_id,
        reason_code: None,
        confirm: true,
        allow_unknown_subject,
        salt: &SALT[..],
        timestamp: "2026-01-01T00:00:00Z",
        sink: &sink,
    };
    // A run that keeps nothing and was given no flag has nothing to record.
    record_choice(&args("plain", false), None, false).unwrap();
    assert!(!journal.exists());

    record_choice(&args("takes", true), None, false).unwrap();
    record_choice(&args("keeps", false), None, true).unwrap();
    record_choice(&args("keeps", true), Some(false), false).unwrap();

    assert_eq!(recorded_choice(&args("plain", false)), None);
    assert_eq!(recorded_choice(&args("takes", false)), Some(true));
    assert_eq!(recorded_choice(&args("keeps", true)), Some(false));
}
