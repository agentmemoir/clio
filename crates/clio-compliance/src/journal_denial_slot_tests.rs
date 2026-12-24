// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which key slot of a subject the production erasure-denial
//! seam answers for.
//!
//! ## Owns
//! - The slot assertions of the probe, over new and released journals
//!
//! ## Does not own
//! - The other probe tests (`journal_denial_tests`), whose scratch fixture these
//!   tests use
//! - The journal under the probe (`erasure_journal`)
//!
//! ## Boundary
//!
//! Tests here break when the slot a verdict answers for changes.
//!
//! Test-only. Never compiled into production builds.

use clio_store::DenialVerdict::{AuthorityUnavailable, Clear, Denied};
use clio_store::{ErasureDenial, sha256_hex};
use clio_types::ErrorCode;

use super::JournalDenialProbe;
use super::journal_denial_tests::{Scratch, write_raw};
use crate::salt::{tombstone_salt_at, tombstone_salt_fingerprint_of};

/// A journal body of `version`, in the bytes the released version writes,
/// denying `subjects` under the salt this deployment resolves.
fn body(scratch: &Scratch, version: u32, subjects: &[&str]) -> String {
    let salt = tombstone_salt_at(&scratch.journal()).expect("resolve the deployment salt");
    let denials: Vec<String> = subjects
        .iter()
        .map(|subject| {
            let hash = sha256_hex(&salt, subject);
            format!(r#"{{"subject_hash":"{hash}","banks":["bank-a"]}}"#)
        })
        .collect();
    format!(
        r#"{{"schema_version":{version},"deployment_id":"released-deployment","generation":{},"salt_fingerprint":"{}","denials":[{}]}}"#,
        subjects.len(),
        tombstone_salt_fingerprint_of(&salt),
        denials.join(",")
    )
}

#[test]
fn a_released_journal_keeps_every_denial_in_force() {
    let scratch = Scratch::new();
    let released = body(&scratch, 1, &["subject-a", "subject-b"]);
    write_raw(&scratch.journal(), released.as_bytes());
    let probe = JournalDenialProbe::new(scratch.journal());
    // The second pass reads the journal that the write moved to the new version.
    for pass in ["loaded", "rewritten"] {
        assert_eq!(probe.verdict("subject-a", None), Denied, "{pass}");
        assert_eq!(probe.verdict("subject-b", None), Denied, "{pass}");
        probe
            .record_denial("subject-c", None, &["bank-a".to_owned()])
            .expect("record a denial");
    }
}

#[test]
fn a_denial_of_a_bank_answers_for_the_slot_of_that_bank_only() {
    let scratch = Scratch::new();
    let probe = JournalDenialProbe::new(scratch.journal());
    probe
        .record_denial("subject-a", Some("bank-a"), &["bank-a".to_owned()])
        .expect("record the denial");
    assert_eq!(probe.verdict("subject-a", Some("bank-a")), Denied);
    assert_eq!(probe.verdict("subject-a", Some("bank-b")), Clear);
    assert_eq!(probe.verdict("subject-a", None), Clear);
}

#[test]
fn a_denial_without_a_bank_answers_for_the_shared_slot_whatever_its_scope() {
    let scratch = Scratch::new();
    let probe = JournalDenialProbe::new(scratch.journal());
    for (subject, scope) in [
        ("subject-a", vec!["bank-a".to_owned()]),
        ("subject-b", vec![]),
    ] {
        probe
            .record_denial(subject, None, &scope)
            .expect("record the denial");
        assert_eq!(probe.verdict(subject, None), Denied, "{subject}");
    }
}

#[test]
fn a_shared_denial_answers_for_the_own_slot_of_a_covered_bank() {
    let scratch = Scratch::new();
    let released = body(&scratch, 1, &["subject-a"]);
    write_raw(&scratch.journal(), released.as_bytes());
    let probe = JournalDenialProbe::new(scratch.journal());
    assert_eq!(probe.verdict("subject-a", Some("bank-a")), Denied);
    assert_eq!(probe.verdict("subject-a", Some("bank-b")), Clear);
    // The slot of the bank still gets a record of its own, once.
    for _ in 0..2 {
        let generation = probe
            .record_denial("subject-a", Some("bank-a"), &["bank-a".to_owned()])
            .expect("record the denial");
        assert_eq!(generation, 2);
    }
}

#[test]
fn a_journal_of_an_unknown_version_is_unavailable_and_kept() {
    let scratch = Scratch::new();
    let probe = JournalDenialProbe::new(scratch.journal());
    for version in [0, 3] {
        let unknown = body(&scratch, version, &["subject-a"]);
        write_raw(&scratch.journal(), unknown.as_bytes());
        for bank in [None, Some("bank-a")] {
            assert_eq!(probe.verdict("subject-a", bank), AuthorityUnavailable);
            let err = probe
                .record_denial("subject-b", bank, &[])
                .expect_err("an unknown version refuses the write");
            assert_eq!(err.code, ErrorCode::ConfigCorrupt, "{}", err.message);
        }
        let kept = std::fs::read(scratch.journal()).expect("read back");
        assert_eq!(kept, unknown.as_bytes(), "version {version}");
    }
}
