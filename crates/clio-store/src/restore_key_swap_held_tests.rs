// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the key-store swap places the staged file it held
//! and checked, or nothing.
//!
//! ## Owns
//! - The placement assertions: a link at the staged name, or an entry swapped
//!   in after the checks, is never left as the key store
//! - The copy assertion: the copy reads the held file, not the staged name
//!
//! ## Does not own
//! - The swap's failure reporting and staging-file rules (see
//!   `restore_key_swap_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::restore_swap::tests::{Scratch, staged_key};

use super::*;

/// A link at the staged name is refused before anything is replaced, so the
/// key store never becomes a link to a file the restore did not check.
#[test]
fn a_staged_key_reached_through_a_link_is_refused_and_no_link_is_placed() {
    let scratch = Scratch::new("place-key-link");
    let real = staged_key(&scratch.0);
    let staged = scratch.join("linked.kms.json");
    std::os::unix::fs::symlink(&real, &staged).expect("plant the link");
    let destination = scratch.join("live.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the destination");

    let report = place_staged_key(&staged, &destination);

    assert!(report.is_partial(), "{report:?}");
    let placed = std::fs::symlink_metadata(&destination).expect("the destination survived");
    assert!(
        placed.file_type().is_file(),
        "a link was placed: {placed:?}"
    );
    assert_eq!(
        std::fs::read(&destination).expect("read the destination"),
        b"the live key store"
    );
}

/// The swap runs under the hold that a run creating a key store takes. A hold
/// that cannot be taken stops the swap before it changes anything.
#[test]
fn a_swap_without_the_hold_on_the_directory_changes_nothing() {
    let scratch = Scratch::new("place-key-hold");
    let staged = staged_key(&scratch.0);
    let live = scratch.join("live");
    std::fs::create_dir(&live).expect("the key store's directory");
    let destination = live.join("clio.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the destination");
    let lock = live.join(".clio-publish.lock");
    std::os::unix::fs::symlink(live.join("elsewhere"), &lock).expect("block the lock file");

    let report = place_staged_key(&staged, &destination);

    assert!(!report.replaced, "{report:?}");
    let failure = report.failure.expect("the failure is reported");
    assert!(failure.contains(".clio-publish.lock"), "{failure}");
    let kept = std::fs::read(&destination).expect("the live key store");
    assert_eq!(kept, b"the live key store");

    std::fs::remove_file(&lock).expect("free the lock file");
    assert!(place_staged_key(&staged, &destination).replaced);
}

/// An entry put at the staged name after the checks, here a link to another
/// valid key store, lands at the destination through the rename; the swap
/// sees it is not the held file, removes it and reports the failure.
#[test]
fn an_entry_swapped_in_after_the_checks_is_removed_not_placed() {
    let scratch = Scratch::new("place-key-swapped");
    let staged = staged_key(&scratch.0);
    let held = clio_config::open_read_no_follow(&staged).expect("hold the staged key");
    let other_dir = scratch.join("other");
    std::fs::create_dir(&other_dir).expect("the other key's directory");
    let other = staged_key(&other_dir);
    let link = scratch.join("swap-link");
    std::os::unix::fs::symlink(&other, &link).expect("make the link");
    std::fs::rename(&link, &staged).expect("swap the link in at the staged name");
    let destination = scratch.join("live.kms.json");

    let report = place_held(&held, &staged, &destination);

    assert!(!report.replaced, "{report:?}");
    assert!(
        report
            .failure
            .as_deref()
            .unwrap_or("")
            .contains("not the staged key store that was checked"),
        "{report:?}"
    );
    assert!(
        std::fs::symlink_metadata(&destination).is_err(),
        "the swapped-in entry was left at the destination"
    );
    assert!(other.exists(), "the link's target was touched");
}

/// The copy reads the held file, so an entry swapped in at the staged name
/// after the checks does not change the bytes that are placed.
#[test]
fn a_copy_places_the_held_bytes_not_the_entry_now_at_the_staged_name() {
    let scratch = Scratch::new("copy-key-held");
    let staged = staged_key(&scratch.0);
    let expected = std::fs::read(&staged).expect("read the staged key");
    let held = clio_config::open_read_no_follow(&staged).expect("hold the staged key");
    std::fs::remove_file(&staged).expect("drop the staged name");
    std::fs::write(&staged, b"other bytes").expect("put another file at the staged name");
    let destination = scratch.join("clio.kms.json");
    let temp = scratch.fresh(".clio-key-swap-held");

    let report = copy_then_swap_at(&held, &destination, &temp);

    assert!(report.replaced, "{report:?}");
    assert_eq!(
        std::fs::read(&destination).expect("the replaced key store"),
        expected
    );
}
