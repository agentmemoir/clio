// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the banks that write a subject for the first
//! time: each gets a key of its own, and an erasure, a backup, a bundle, and a
//! peer act on that key alone.
//!
//! ## Owns
//! - The scenarios of a new store
//!
//! ## Does not own
//! - The scenarios of a store of an earlier release (`released`)
//! - The scenarios of a denial from a peer (`carrier`)
//! - The same rules at the store API (`first_write_tests` in `clio-store`)
//!
//! ## Boundary
//!
//! Changes to the key that a first write gets should normally require changes
//! here.
//!
//! Keep this module focused on first writes through the built binary.

use crate::export_seal_test_support::{export_recipient, open_export_seal};
use crate::site::{A, B, Backend, SUBJECT, Site, on_postgres};
use crate::sync_wire_support::TOKEN;
use serde_json::json;

/// Every value of the subject in `bank` is sealed under the slot its key row
/// names, and no other bank and no shared key has that slot.
fn assert_own_slot(site: &Site, bank: &str) {
    let slots = site.slots();
    let own = &slots[bank];
    assert_ne!(own, SUBJECT, "{bank} uses the shared key");
    let holders = slots.values().filter(|slot| *slot == own).count();
    assert_eq!(holders, 1, "{bank} shares its key: {slots:?}");
    let sealing = site.sealing_slots(bank);
    assert!(sealing.iter().eq([own]), "{bank}: {sealing:?}, not {own}");
}

fn each_bank_gets_a_key_of_its_own(backend: Backend) {
    for order in [[A, B], [B, A]] {
        let site = backend.site("own-key");
        for bank in order {
            site.write(bank);
        }
        for bank in order {
            assert_own_slot(&site, bank);
            assert!(site.reads(bank));
        }
    }
}

/// An erasure bound to one bank leaves the other bank readable and writable, and
/// a backup taken after it restores to the same state.
fn an_erasure_of_one_bank_and_a_restore_keep_the_other(backend: Backend) {
    let site = backend.site("erase-one");
    site.write(A);
    site.write(B);

    let erased = site.erase_bound_to(A);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_eq!(erased["erased_banks"], json!([A]), "{erased}");
    assert!(!site.reads(A) && site.reads(B));
    assert!(site.refuses(A) && !site.refuses(B));

    let target = backend.site("erase-one-target");
    site.back_up_into(&target);
    assert!(!target.reads(A) && target.reads(B));
}

fn an_import_into_another_bank_gets_a_key_of_its_own(backend: Backend) {
    let site = backend.site("import");
    site.write(A);
    let bundle = site.file("bundle.json");
    site.ok(&[
        "export",
        "--out",
        &bundle,
        "--content-mode",
        "dsar_plaintext",
        "--readable-export-opt-in",
        "true",
        "--recipient",
        &export_recipient(),
        "--subject",
        SUBJECT,
        "--bank",
        A,
        "--actor",
        "harness",
    ]);
    let sealed = std::fs::read(&bundle).expect("read the bundle");
    let opened = open_export_seal(&sealed).expect("open the bundle");
    std::fs::write(&bundle, opened).expect("write the opened bundle");
    site.ok(&[
        "import", "--source", &bundle, "--bank", "bank-d", "--actor", "harness",
    ]);
    assert_own_slot(&site, "bank-d");
    assert!(site.reads_from("bank-d", A));

    let erased = site.erase_bound_to(A);
    assert_eq!(erased["erased_banks"], json!([A]), "{erased}");
    assert!(site.reads_from("bank-d", A));
}

/// Two processes write a new subject at the same time: one key row, one key, and
/// both values read back.
fn two_first_writers_share_one_key(backend: Backend) {
    let site = backend.site("race");
    site.ok(&["triple", "add", "other", "likes", "tea", "--bank", A]);
    let keys = site.key_count();
    for writer in ["likes", "drinks"].map(|predicate| site.start_triple(A, predicate)) {
        let output = writer.wait_with_output().expect("wait for clio");
        let refusal = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{refusal}");
    }
    assert_own_slot(&site, A);
    assert_eq!(site.key_count(), keys + 1);
    for predicate in ["likes", "drinks"] {
        let found = site.ok(&["triple", "query", "person", predicate, "--bank", A]);
        assert!(found.to_string().contains("tea"), "{found}");
    }
}

/// A bank that takes its first record of the subject from a peer seals it under
/// a key of its own.
fn a_record_from_a_peer_gets_the_key_of_its_bank(backend: Backend) {
    let peer = backend.site("peer");
    peer.write(A);
    let served = peer.serve(&[B]);
    let origin = Backend::Sqlite.site("peer-origin");
    origin.write(B);
    origin.ok(&[
        "sync",
        "push",
        "--remote",
        served.remote(),
        "--token",
        TOKEN,
        "--banks",
        B,
    ]);

    assert_own_slot(&peer, A);
    assert_own_slot(&peer, B);
    assert!(peer.reads(A), "{}", served.logs());
    assert!(peer.reads_belief(B, B), "{}", served.logs());
}

/// The write that makes the key of a bank and then fails leaves a key that no row
/// names. A backup of that store verifies and restores.
fn a_failed_first_write_does_not_stop_a_restore(backend: Backend) {
    let site = backend.site("failed-write");
    site.write(B);
    let keys = site.key_count();
    let (refuse, allow) = match backend {
        Backend::Sqlite => (
            "CREATE TRIGGER stop_key_rows BEFORE INSERT ON subject_bank_keys
             BEGIN SELECT RAISE(ABORT, 'stopped'); END;",
            "DROP TRIGGER stop_key_rows;",
        ),
        Backend::Postgres => (
            "ALTER TABLE subject_bank_keys ADD CONSTRAINT stop_key_rows CHECK (false) NOT VALID;",
            "ALTER TABLE subject_bank_keys DROP CONSTRAINT stop_key_rows;",
        ),
    };
    site.execute(refuse);
    assert!(
        !site
            .run(&[
                "triple",
                "add",
                "person",
                "likes",
                "tea",
                "--subject-id",
                SUBJECT,
                "--bank",
                A
            ])
            .status
            .success()
    );
    site.execute(allow);
    assert_eq!(site.key_count(), keys + 1, "the key without a row");

    let target = backend.site("failed-write-target");
    site.back_up_into(&target);
    assert!(target.reads(B));
    site.write(A);
    assert!(site.reads(A));
}

#[test]
fn sqlite_each_bank_gets_a_key_of_its_own() {
    each_bank_gets_a_key_of_its_own(Backend::Sqlite);
}

#[test]
fn postgres_each_bank_gets_a_key_of_its_own() {
    on_postgres(each_bank_gets_a_key_of_its_own);
}

#[test]
fn sqlite_an_erasure_of_one_bank_and_a_restore_keep_the_other() {
    an_erasure_of_one_bank_and_a_restore_keep_the_other(Backend::Sqlite);
}

#[test]
fn postgres_an_erasure_of_one_bank_and_a_restore_keep_the_other() {
    on_postgres(an_erasure_of_one_bank_and_a_restore_keep_the_other);
}

#[test]
fn sqlite_an_import_into_another_bank_gets_a_key_of_its_own() {
    an_import_into_another_bank_gets_a_key_of_its_own(Backend::Sqlite);
}

#[test]
fn postgres_an_import_into_another_bank_gets_a_key_of_its_own() {
    on_postgres(an_import_into_another_bank_gets_a_key_of_its_own);
}

#[test]
fn sqlite_two_first_writers_share_one_key() {
    two_first_writers_share_one_key(Backend::Sqlite);
}

#[test]
fn postgres_two_first_writers_share_one_key() {
    on_postgres(two_first_writers_share_one_key);
}

#[test]
fn sqlite_a_record_from_a_peer_gets_the_key_of_its_bank() {
    a_record_from_a_peer_gets_the_key_of_its_bank(Backend::Sqlite);
}

#[test]
fn postgres_a_record_from_a_peer_gets_the_key_of_its_bank() {
    on_postgres(a_record_from_a_peer_gets_the_key_of_its_bank);
}

#[test]
fn sqlite_a_failed_first_write_does_not_stop_a_restore() {
    a_failed_first_write_does_not_stop_a_restore(Backend::Sqlite);
}

#[test]
fn postgres_a_failed_first_write_does_not_stop_a_restore() {
    on_postgres(a_failed_first_write_does_not_stop_a_restore);
}
