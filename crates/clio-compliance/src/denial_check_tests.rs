// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the denial check a first write asks,
//! over each state the journal of a deployment can have.
//!
//! ## Owns
//! - A missing, empty, released, current and unreadable journal
//! - The path the check reads
//!
//! ## Does not own
//! - Matching one denial (`journal_denial_tests`)
//!
//! ## Boundary
//!
//! Changes to what the check answers should normally require changes here.
//! Changes to the journal format should not.
//!
//! Keep this module focused on the denial check of one deployment.

use super::deployment_denial_check;
use crate::erasure_journal::initialize_new_empty;
use crate::journal_denial::JournalDenialProbe;
use crate::journal_denial::journal_denial_tests::write_raw;
use crate::salt::{tombstone_salt_at, tombstone_salt_fingerprint_of};
use crate::test_unique::unique;
use clio_store::DenialVerdict::{AuthorityUnavailable, Clear, Denied};
use clio_store::{ErasureDenial, sha256_hex};
use std::path::PathBuf;

/// An empty directory removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(unique("denial-check"));
        std::fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }

    fn journal(&self) -> PathBuf {
        self.0.join("journal.json")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_deployment_that_never_erased_is_clear_and_gets_no_files() {
    let scratch = Scratch::new();
    let check = deployment_denial_check(Some(scratch.journal()), &|_| None);
    assert_eq!(check("s", None), Clear);
    assert_eq!(std::fs::read_dir(&scratch.0).expect("list").count(), 0);
    initialize_new_empty(&scratch.journal()).expect("empty journal");
    assert_eq!(check("s", Some("bank-a")), Clear);
}

#[test]
fn a_denial_recorded_after_the_check_was_made_counts() {
    let scratch = Scratch::new();
    let check = deployment_denial_check(Some(scratch.journal()), &|_| None);
    let banks = ["bank-a".to_owned()];
    initialize_new_empty(&scratch.journal()).expect("empty journal");
    let journal = JournalDenialProbe::new(scratch.journal());
    journal
        .record_denial("one-bank", Some("bank-a"), &banks)
        .expect("deny one bank");
    assert_eq!(check("one-bank", Some("bank-a")), Denied);
    assert_eq!(check("one-bank", Some("bank-b")), Clear);
    assert_eq!(check("one-bank", None), Clear);
    journal
        .record_denial("shared", None, &banks)
        .expect("deny the shared slot");
    assert_eq!(check("shared", None), Denied);
    assert_eq!(check("other", None), Clear);
}

#[test]
fn a_released_denial_counts_and_an_unreadable_journal_is_no_answer() {
    let scratch = Scratch::new();
    let salt = tombstone_salt_at(&scratch.journal()).expect("salt");
    let released = format!(
        r#"{{"schema_version":1,"deployment_id":"released","generation":1,"salt_fingerprint":"{}","denials":[{{"subject_hash":"{}","banks":["bank-a"]}}]}}"#,
        tombstone_salt_fingerprint_of(&salt),
        sha256_hex(&salt, "denied")
    );
    write_raw(&scratch.journal(), released.as_bytes());
    let check = deployment_denial_check(Some(scratch.journal()), &|_| None);
    assert_eq!(check("denied", None), Denied);
    assert_eq!(check("other", None), Clear);
    write_raw(&scratch.journal(), b"not a journal");
    assert_eq!(check("other", None), AuthorityUnavailable);
}

#[test]
fn the_document_names_the_journal_before_the_environment() {
    let (document, deployment) = (Scratch::new(), Scratch::new());
    write_raw(&deployment.journal(), b"not a journal");
    let env = |key: &str| {
        (key == clio_config::ERASURE_JOURNAL_FILE_ENV)
            .then(|| deployment.journal().to_string_lossy().into_owned())
    };
    let named = deployment_denial_check(Some(document.journal()), &env);
    assert_eq!(named("s", None), Clear);
    let resolved = deployment_denial_check(None, &env);
    assert_eq!(resolved("s", None), AuthorityUnavailable);
}
