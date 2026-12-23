// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the key slot of a journal denial and the move of a journal
//! from the released schema version to the current one.
//!
//! ## Owns
//! - The slot assertions of the record operation, and the version assertions of
//!   the load, the record, and the handoff
//!
//! ## Does not own
//! - The other journal model and operation tests (`erasure_journal_tests`), whose
//!   scratch fixture these tests use
//!
//! ## Boundary
//!
//! Tests here break when the slot rule or the accepted schema versions change.
//!
//! Test-only. Never compiled into production builds.

use super::erasure_journal_tests::{Scratch, load_current, write_raw};
use super::{JournalState, SCHEMA_VERSION, handoff, load_journal, record_denial};

/// A journal body in the bytes the released version writes, denying two
/// subjects under `fingerprint`.
fn released_body(fingerprint: &str) -> String {
    format!(
        r#"{{"schema_version":1,"deployment_id":"released-deployment","generation":2,"salt_fingerprint":"{fingerprint}","denials":[{{"subject_hash":"subject-a","banks":["bank-a","bank-b"]}},{{"subject_hash":"subject-b","banks":[]}}]}}"#
    )
}

#[test]
fn a_released_journal_loads_with_shared_slot_denials_and_moves_on_the_next_write() {
    let scratch = Scratch::new();
    let path = scratch.journal();
    let live = crate::tombstone_salt_fingerprint_at(&path).expect("resolve the deployment salt");
    write_raw(&path, released_body(&live).as_bytes());

    let loaded = load_current(&path);
    assert_eq!(loaded.denials.len(), 2);
    for subject in ["subject-a", "subject-b"] {
        assert!(loaded.denies_slot(subject, None), "{subject}");
        assert!(!loaded.denies_slot(subject, Some("bank-a")), "{subject}");
    }

    let generation = record_denial(&path, "subject-c", None, &[]).expect("record a denial");
    assert_eq!(generation, 3, "the generation continues");
    let body = std::fs::read_to_string(&path).expect("read the journal");
    assert!(
        body.starts_with(&format!(r#"{{"schema_version":{SCHEMA_VERSION},"#)),
        "the write stores the current version: {body}"
    );
    let moved = load_current(&path);
    assert_eq!(moved.deployment_id, "released-deployment");
    assert_eq!(moved.salt_fingerprint, Some(live));
    assert_eq!(moved.denials[..2], loaded.denials, "no denial is lost");
    assert!(moved.denies_slot("subject-c", None));
}

#[test]
fn a_released_journal_hands_off_in_the_current_version() {
    let scratch = Scratch::new();
    let (source, destination) = (scratch.root.join("src.json"), scratch.root.join("dst.json"));
    write_raw(&source, released_body("fp-released").as_bytes());
    let handed = handoff(&source, &destination).expect("hand off");
    assert_eq!(handed.schema_version, SCHEMA_VERSION);
    assert_eq!(load_current(&destination), handed);
    // A copy that is still in the released version is the same authority.
    write_raw(&destination, released_body("fp-released").as_bytes());
    assert_eq!(handoff(&source, &destination).expect("repeat"), handed);
}

#[test]
fn a_released_version_body_that_names_a_bank_is_damaged() {
    let scratch = Scratch::new();
    let path = scratch.journal();
    let denial = r#"{"subject_hash":"s","bank":"bank-a","banks":[]}"#;
    for (version, damaged) in [(1, true), (2, false)] {
        let body = format!(
            r#"{{"schema_version":{version},"deployment_id":"d","generation":1,"denials":[{denial}]}}"#
        );
        write_raw(&path, body.as_bytes());
        assert_eq!(
            load_journal(&path) == JournalState::Damaged,
            damaged,
            "version {version}"
        );
    }
}

#[test]
fn each_slot_of_a_subject_records_its_own_denial_once() {
    let scratch = Scratch::new();
    let path = scratch.journal();
    let slots = [Some("bank-a"), None, Some("bank-b")];
    for (recorded, slot) in slots.into_iter().enumerate() {
        assert!(
            recorded == 0 || !load_current(&path).denies_slot("subject-a", slot),
            "an earlier denial does not cover {slot:?}"
        );
        let expected = recorded as u64 + 1;
        for attempt in ["first", "repeated"] {
            let generation = record_denial(&path, "subject-a", slot, &[]).expect("record");
            assert_eq!(generation, expected, "{attempt} denial of {slot:?}");
        }
    }
    let journal = load_current(&path);
    let recorded: Vec<_> = journal.denials.iter().map(|d| d.bank.as_deref()).collect();
    assert_eq!(recorded, slots);
}
