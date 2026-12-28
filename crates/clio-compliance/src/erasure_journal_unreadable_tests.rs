// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what the journal operations report
//! when the file system cannot read the journal.
//!
//! ## Owns
//! - The unreadable state of a load, a denial, a handoff, and a denial verdict
//!
//! ## Does not own
//! - The damaged and current states (see `erasure_journal_tests`)
//! - The raw read classification (see `erasure_journal_file_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on a journal that cannot be read.

use super::erasure_journal_tests::Scratch;
use super::*;
use crate::journal_denial::JournalDenialProbe;
use clio_store::{DenialVerdict, ErasureDenial};
use std::path::PathBuf;

/// A journal path below a regular file: every account, root included, gets an
/// error other than "not found" there.
fn unreadable(scratch: &Scratch) -> PathBuf {
    let blocker = scratch.root.join("blocker");
    fs::write(&blocker, b"not a directory").expect("write the blocking file");
    blocker.join("erasure-journal.json")
}

#[test]
fn a_journal_that_cannot_be_read_is_not_damaged() {
    let scratch = Scratch::new();
    let path = unreadable(&scratch);

    assert_eq!(
        load_journal(&path),
        JournalState::Unreadable(ErrorKind::NotADirectory)
    );
    let err = record_denial(&path, "subject-a", None, &[]).expect_err("nothing to record in");
    assert_eq!(err.code, ErrorCode::Internal, "{}", err.message);
    assert!(err.message.contains("failed to read"), "{}", err.message);
}

#[test]
fn a_handoff_reports_the_side_it_cannot_read() {
    let scratch = Scratch::new();
    let blocked = unreadable(&scratch);
    let current = scratch.root.join("current.json");
    initialize_new_empty(&current).expect("initialize a journal");

    for (source, destination) in [(&blocked, &current), (&current, &blocked)] {
        let err = handoff(source, destination).expect_err("one side cannot be read");
        assert_eq!(err.code, ErrorCode::Internal, "{}", err.message);
        assert!(
            err.message.contains(&blocked.display().to_string()),
            "{}",
            err.message
        );
    }
}

#[test]
fn a_subject_is_not_clear_when_the_journal_cannot_be_read() {
    let scratch = Scratch::new();
    let dir = scratch.root.join("journal");
    fs::create_dir(&dir).expect("create the journal directory");
    let path = dir.join("erasure-journal.json");
    // The probe resolves its salt first, so only the journal read fails below.
    let probe = JournalDenialProbe::new(path);
    assert_eq!(probe.verdict("subject-a", None), DenialVerdict::Clear);
    fs::rename(&dir, scratch.root.join("moved")).expect("move the directory away");
    fs::write(&dir, b"not a directory").expect("block the journal path");

    assert_eq!(
        probe.verdict("subject-a", None),
        DenialVerdict::AuthorityUnavailable
    );
}
