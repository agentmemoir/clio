// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the SQLite store swap places the staged payload it
//! held and checked, or nothing.
//!
//! ## Owns
//! - The placement assertions: a link at the staged name, or an entry swapped
//!   in after the checks, is never left as the store
//!
//! ## Does not own
//! - The swap's sidecar, lock and key rules (see `restore_swap_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::restore_swap::tests::{Scratch, populated_store, staged_payload};
use crate::restore_swap::{SwapRequest, swap_sqlite_store};

use super::*;

/// A link at the staged payload name is refused before anything is replaced,
/// so the store never becomes a link to a file the restore did not check.
#[test]
fn a_staged_payload_reached_through_a_link_is_refused_and_nothing_is_replaced() {
    let scratch = Scratch::new("payload-link");
    let real = staged_payload(&scratch.0, 2);
    let staged = scratch.join("linked-payload.db");
    std::os::unix::fs::symlink(&real, &staged).expect("plant the link");
    let target = scratch.join("clio.db");
    populated_store(&target, 3);
    let before = std::fs::read(&target).expect("read the target");

    let error = swap_sqlite_store(&SwapRequest {
        staged_payload: staged.clone(),
        target: target.clone(),
        key: None,
    })
    .expect_err("a link at the staged name must be refused");

    assert!(
        error.message.contains("staged payload"),
        "{}",
        error.message
    );
    let placed = std::fs::symlink_metadata(&target).expect("the target survived");
    assert!(
        placed.file_type().is_file(),
        "a link was placed: {placed:?}"
    );
    assert_eq!(std::fs::read(&target).expect("read the target"), before);
}

/// Another database put at the staged name after the hold lands on the store
/// through the rename; the placement sees it is not the held file, removes it
/// and reports the failure.
#[test]
fn an_entry_swapped_in_after_the_checks_is_removed_not_left_as_the_store() {
    let scratch = Scratch::new("payload-swapped");
    let staged = staged_payload(&scratch.0, 2);
    let (held, _) = hold_payload(&staged).expect("hold the staged payload");
    let other_dir = scratch.join("other");
    std::fs::create_dir(&other_dir).expect("the other payload's directory");
    let other = staged_payload(&other_dir, 5);
    std::fs::rename(&other, &staged).expect("swap another file in at the staged name");
    let target = scratch.join("clio.db");
    populated_store(&target, 3);

    let failure = place_held_payload(held, &staged, &target)
        .expect("the rename itself succeeds")
        .expect("the swapped-in entry is reported");

    assert!(
        failure.contains("not replaced by the staged payload that was checked"),
        "{failure}"
    );
    assert!(
        std::fs::symlink_metadata(&target).is_err(),
        "the swapped-in entry was left as the store"
    );
}

/// The held payload itself is placed and confirmed.
#[test]
fn the_held_payload_is_placed_and_confirmed() {
    let scratch = Scratch::new("payload-held");
    let staged = staged_payload(&scratch.0, 2);
    let expected = std::fs::read(&staged).expect("read the staged payload");
    let (held, bytes) = hold_payload(&staged).expect("hold the staged payload");
    let target = scratch.join("clio.db");

    let failure = place_held_payload(held, &staged, &target).expect("the rename succeeds");

    assert_eq!(failure, None);
    assert_eq!(bytes, expected.len() as u64);
    assert_eq!(std::fs::read(&target).expect("read the target"), expected);
}

/// A missing payload keeps its `NotFound` code, and a directory at the
/// staged name is refused.
#[test]
fn a_missing_or_non_file_payload_is_refused() {
    let scratch = Scratch::new("payload-missing");
    let missing = hold_payload(&scratch.join("absent.db")).expect_err("no payload");
    assert_eq!(missing.code, ErrorCode::NotFound, "{}", missing.message);
    let dir = scratch.join("dir.db");
    std::fs::create_dir(&dir).expect("a directory at the staged name");
    let not_file = hold_payload(&dir).expect_err("a directory is not a payload");
    assert_eq!(
        not_file.code,
        ErrorCode::InvalidArgument,
        "{}",
        not_file.message
    );
}

/// The misplaced report is partial, names the store step, and leaves the key
/// store alone.
#[test]
fn a_misplaced_store_is_reported_as_a_failed_store_step() {
    let report = misplaced_report(7, Vec::new(), true, "swapped".to_owned());

    assert!(report.is_partial());
    assert_eq!(report.failed_step, Some(FAILED_STEP_STORE));
    assert!(!report.key_replaced);
    assert_eq!(report.failure.as_deref(), Some("swapped"));
}
