// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving what an append leaves in the
//! erasure journal.
//!
//! ## Owns
//! - A denial recorded once, and a marker recorded by every call
//! - The generation each entry moves
//!
//! ## Does not own
//! - The load, the shape and the salt check of the journal (`erasure_journal_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a marker is not newer than what the journal held before.
//!
//! Test-only. Never compiled into production builds.

use super::super::erasure_journal_tests::{Scratch, load_current};
use super::{record_denial, record_markers};

/// The hash of each entry of the journal, in order, and its generation.
fn entries(scratch: &Scratch) -> (Vec<String>, u64) {
    let journal = load_current(&scratch.journal());
    let hashes = journal.denials.into_iter().map(|d| d.subject_hash);
    (hashes.collect(), journal.generation)
}

#[test]
fn a_denial_is_recorded_once_and_a_marker_by_every_call() {
    let scratch = Scratch::new();
    let path = scratch.journal();
    let banks = ["bank-a".to_owned()];
    for _ in 0..2 {
        assert_eq!(record_denial(&path, "subject", None, &banks).unwrap(), 1);
    }

    record_markers(&path, vec!["one".to_owned(), "two".to_owned()]).unwrap();
    record_markers(&path, vec!["one".to_owned()]).unwrap();

    let expected = ["subject", "one", "two", "one"].map(str::to_owned).to_vec();
    assert_eq!(entries(&scratch), (expected, 4));
    let newer = load_current(&path);
    let newer: Vec<_> = newer
        .denials_after(3)
        .iter()
        .map(|d| &d.subject_hash)
        .collect();
    assert_eq!(newer, ["one"], "the repeated marker is the newest entry");
}

#[test]
fn a_marker_names_no_bank_and_no_marker_writes_no_journal() {
    let scratch = Scratch::new();
    record_markers(&scratch.journal(), Vec::new()).unwrap();
    assert!(!scratch.journal().exists());

    record_markers(&scratch.journal(), vec!["one".to_owned()]).unwrap();

    let marker = load_current(&scratch.journal()).denials.remove(0);
    assert_eq!((marker.bank, marker.banks), (None, Vec::new()));
}
