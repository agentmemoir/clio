// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for a store of an earlier release, where every bank
//! seals a subject under one shared key, after this build opens it.
//!
//! ## Owns
//! - The banks that keep the shared key, and the bank that does not
//! - A subject that was erased before the upgrade
//!
//! ## Does not own
//! - The scenarios of a new store (`first_write`)
//! - The move of a bank off the shared key (`carrier`)
//! - The restore of an archive of that format (`old_archive_restore`)
//!
//! ## Boundary
//!
//! Changes to which key a bank of an earlier release uses should normally require
//! changes here.
//!
//! Keep this module focused on stores of an earlier release.

use crate::site::{A, B, Backend, SUBJECT, on_postgres};
use clio::store::shared_slot_test_support::RELEASED_SCHEMA;
use serde_json::json;

const C: &str = "bank-c";

/// Both banks go on under the shared key, so a caller that reaches one of them
/// cannot erase the subject, and the owner erases it in both.
fn banks_with_old_values_keep_the_shared_key(backend: Backend) {
    let site = backend.released_site("released-shared", &[A, B]);
    assert!(site.reads(A) && site.reads(B));
    for bank in [A, B] {
        assert!(!site.refuses(bank));
        assert_eq!(site.slots()[bank], SUBJECT);
        assert!(site.sealing_slots(bank).iter().eq([SUBJECT]));
    }

    let refused = site.erase_bound_to(A);
    assert_eq!(refused["code"], json!("forbidden"), "{refused}");
    assert!(site.reads(A) && site.reads(B));

    site.erase_as_owner(A);
    assert!(!site.reads(A) && !site.reads(B));
    assert!(site.refuses(A) && site.refuses(B));
}

/// A bank that is new to the subject gets a key of its own. An erasure of that
/// bank keeps the old values, and an erasure of the old bank keeps the new ones.
fn a_new_bank_gets_a_key_beside_the_shared_one(backend: Backend) {
    for (erased, kept) in [(C, A), (A, C)] {
        let site = backend.released_site("released-new-bank", &[A]);
        site.write(C);
        assert!(!site.refuses(A));
        let slots = site.slots();
        assert_eq!(slots[A], SUBJECT);
        assert_ne!(slots[C], SUBJECT);
        assert!(site.sealing_slots(C).iter().eq([&slots[C]]));
        assert!(site.sealing_slots(A).iter().eq([SUBJECT]));

        let report = site.erase_bound_to(erased);
        assert_eq!(report["erased_banks"], json!([erased]), "{report}");
        assert!(!site.reads(erased) && site.reads(kept));
        assert!(site.refuses(erased) && !site.refuses(kept));
    }
}

fn a_subject_erased_before_the_upgrade_stays_refused(backend: Backend) {
    let site = backend.released_site("released-erased", &[A]);
    site.erase_as_owner(A);
    site.execute(RELEASED_SCHEMA);
    for bank in [A, B] {
        assert!(site.refuses(bank), "{bank} takes the subject back");
    }
    assert!(site.slots().is_empty());
    assert!(!site.reads(A));
}

#[test]
fn sqlite_banks_with_old_values_keep_the_shared_key() {
    banks_with_old_values_keep_the_shared_key(Backend::Sqlite);
}

#[test]
fn postgres_banks_with_old_values_keep_the_shared_key() {
    on_postgres(banks_with_old_values_keep_the_shared_key);
}

#[test]
fn sqlite_a_new_bank_gets_a_key_beside_the_shared_one() {
    a_new_bank_gets_a_key_beside_the_shared_one(Backend::Sqlite);
}

#[test]
fn postgres_a_new_bank_gets_a_key_beside_the_shared_one() {
    on_postgres(a_new_bank_gets_a_key_beside_the_shared_one);
}

#[test]
fn sqlite_a_subject_erased_before_the_upgrade_stays_refused() {
    a_subject_erased_before_the_upgrade_stays_refused(Backend::Sqlite);
}

#[test]
fn postgres_a_subject_erased_before_the_upgrade_stays_refused() {
    on_postgres(a_subject_erased_before_the_upgrade_stays_refused);
}
