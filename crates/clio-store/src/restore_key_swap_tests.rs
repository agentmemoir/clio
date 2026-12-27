// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the key-store placement (`place_staged_key`): the
//! failure reporting the caller must surface, the staged-then-swapped sequence
//! when the staged key does not already sit beside its destination, and the
//! exclusive create that refuses a staging path this code did not just make.
//!
//! ## Owns
//! - The `place_staged_key` assertions
//! - The staging-file assertions: a planted entry is refused, owner-only mode
//! - The swap-level assertions: the copy-then-swap sequence, run with the
//!   staging path supplied, so a planted entry there stops the swap
//!
//! ## Does not own
//! - The SQLite file swap (see `restore_swap_tests`)
//! - The restore flow that calls it (see `clio`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::restore_swap::tests::{Scratch, damaged_key, staged_key};
use std::fs::File;
use std::path::PathBuf;

use super::*;

#[test]
fn a_staged_key_that_is_not_a_key_store_is_reported_and_the_destination_survives() {
    let scratch = Scratch::new("place-key-junk");
    let staged = scratch.fresh("junk.kms.json");
    std::fs::write(&staged, b"not a key store at all").expect("seed the staged file");
    let destination = scratch.join("live.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the destination");

    let report = place_staged_key(&staged, &destination);

    assert!(report.is_partial());
    assert!(
        report
            .failure
            .as_deref()
            .unwrap_or("")
            .contains("key-store")
    );
    assert_eq!(
        std::fs::read(&destination).expect("the destination survived"),
        b"the live key store"
    );
}

#[test]
fn a_staged_key_outside_the_destination_directory_is_copied_then_swapped() {
    let scratch = Scratch::new("place-key-copy");
    let staged = staged_key(&scratch.0);
    let expected = std::fs::read(&staged).expect("read the staged key");
    // A subdirectory of the scratch dir: the staged key does not already
    // sit beside its destination, so the swap copies first.
    let destination_dir = scratch.join("data");
    std::fs::create_dir_all(&destination_dir).expect("the destination directory");
    let destination = destination_dir.join("clio.kms.json");

    let report = place_staged_key(&staged, &destination);

    assert!(!report.is_partial(), "{report:?}");
    assert!(report.replaced);
    assert_eq!(
        std::fs::read(&destination).expect("the replaced key store"),
        expected,
        "the key store is the staged bytes"
    );
    // On one filesystem the rename consumes the staged original, the same
    // way the SQLite swap's key rename does.
    assert!(
        !staged.exists(),
        "the staged key was consumed by the rename"
    );
}

#[test]
fn a_key_destination_with_no_directory_is_reported() {
    let scratch = Scratch::new("place-key-bare");
    let staged = staged_key(&scratch.0);
    // A destination with no parent directory: there is nowhere to stage the
    // copy, and the failure is reported, not a panic.
    //
    // `copy_then_swap` is called directly on purpose. `place_staged_key` only
    // reaches this branch after a rename has already failed, and a bare
    // relative destination renames successfully into the current directory
    // whenever that directory is writable. Going through the caller made this
    // test assert on the host's filesystem layout instead of on the code: it
    // failed on every machine, and it dropped a real key store into the crate
    // directory as a side effect.
    let bare = PathBuf::from("clio.kms.json");

    let held = File::open(&staged).expect("hold the staged key");

    let report = copy_then_swap(&held, &bare);

    assert!(report.is_partial());
    assert!(!report.replaced);
    assert!(
        report
            .failure
            .as_deref()
            .unwrap_or("")
            .contains("no directory"),
        "{report:?}"
    );
    // The branch reports before it touches the filesystem, so nothing is
    // created in the current directory.
    assert!(!bare.exists());
}

#[test]
fn a_copy_that_cannot_stage_is_reported_and_leaves_nothing() {
    let scratch = Scratch::new("place-key-nodir");
    let staged = staged_key(&scratch.0);
    // The destination's directory is gone, so neither the rename nor the
    // staged copy can be written there. A restore meets this only when the
    // directory goes away after it took the hold; without the directory, it
    // cannot take the hold and never gets here.
    let destination = scratch.join("missing-dir").join("clio.kms.json");

    let report = place_staged_key(&staged, &destination);

    assert!(!report.replaced);
    let failure = report.failure.expect("the failure is reported");
    assert!(failure.contains("could not be staged"), "{failure}");
    assert!(!destination.exists());
}

#[test]
fn a_rename_that_cannot_complete_is_reported_and_the_temp_copy_is_removed() {
    let scratch = Scratch::new("place-key-rename");
    let staged = staged_key(&scratch.0);
    // The destination is an existing directory: the copy stages fine, the
    // rename over it fails, and the staged temp copy must not survive.
    let destination = scratch.join("clio.kms.json");
    std::fs::create_dir_all(&destination).expect("make the destination a directory");

    let report = place_staged_key(&staged, &destination);

    assert!(report.is_partial());
    assert!(!report.replaced);
    assert!(
        report
            .failure
            .as_deref()
            .unwrap_or("")
            .contains("was not replaced"),
        "{report:?}"
    );
    // No temp copy survives the failed rename.
    let leftovers: Vec<_> = std::fs::read_dir(&scratch.0)
        .expect("read the scratch dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".clio-key-swap-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp copies left behind: {leftovers:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_staging_path_is_refused_and_the_victim_is_untouched() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("staging-symlink");
    let victim = scratch.fresh("victim.txt");
    std::fs::write(&victim, b"the victim's bytes").expect("seed the victim");
    // A planted symlink at the path this code will pick: writing through it
    // would put the key material into someone else's file.
    let planted = scratch.join("planted-swap");
    symlink(&victim, &planted).expect("plant the symlink");

    let error = create_staging_file(&planted).expect_err("a planted symlink is refused");

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{error:?}");
    assert_eq!(
        std::fs::read(&victim).expect("the victim survived"),
        b"the victim's bytes"
    );
}

/// The staging create opens with `FILE_FLAG_OPEN_REPARSE_POINT` on Windows,
/// so a dangling link at the staging name is refused as an existing entry and
/// nothing is created at its target.
#[cfg(windows)]
#[test]
fn a_dangling_reparse_point_at_the_staging_path_is_refused_and_nothing_is_created() {
    let scratch = Scratch::new("staging-dangling");
    let absent = scratch.join("absent-target");
    let planted = scratch.join("planted-swap");
    std::os::windows::fs::symlink_file(&absent, &planted).expect("plant the link");

    let error = create_staging_file(&planted).expect_err("a dangling link is refused");

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{error:?}");
    assert!(!absent.exists(), "nothing is created through the link");
}

#[test]
fn a_file_already_at_the_staging_path_is_refused_and_its_bytes_survive() {
    let scratch = Scratch::new("staging-existing");
    let planted = scratch.join("planted-swap");
    std::fs::write(&planted, b"planted bytes").expect("plant the file");

    let error = create_staging_file(&planted).expect_err("an existing file is refused");

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists, "{error:?}");
    assert_eq!(
        std::fs::read(&planted).expect("the planted file survived"),
        b"planted bytes"
    );
}

#[test]
fn a_swap_with_a_planted_file_at_the_staging_path_is_refused() {
    let scratch = Scratch::new("swap-planted-file");
    let staged = staged_key(&scratch.0);
    let destination = scratch.join("clio.kms.json");
    // The staging path is supplied, so the entry sits exactly where the create
    // will look. This is the swap itself, not `create_staging_file` alone: a
    // swap that wrote the copy with `std::fs::copy` would truncate this file,
    // report `replaced`, and leave these assertions to fail.
    let temp = scratch.fresh(".clio-key-swap-planted");
    std::fs::write(&temp, b"planted bytes").expect("plant the file");

    let held = File::open(&staged).expect("hold the staged key");

    let report = copy_then_swap_at(&held, &destination, &temp);

    assert!(!report.replaced, "{report:?}");
    let failure = report.failure.as_deref().unwrap_or("");
    assert!(failure.contains("could not be staged beside"), "{report:?}");
    assert!(
        failure.contains(&scratch.0.display().to_string()),
        "the failure does not name the staging directory: {report:?}"
    );
    assert_eq!(
        std::fs::read(&temp).expect("the planted file survived"),
        b"planted bytes"
    );
    assert!(!destination.exists(), "the destination was created");
}

#[cfg(unix)]
#[test]
fn a_swap_with_a_planted_symlink_at_the_staging_path_is_refused() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("swap-planted-symlink");
    let staged = staged_key(&scratch.0);
    let destination = scratch.join("clio.kms.json");
    let victim = scratch.join("victim.txt");
    std::fs::write(&victim, b"the victim's bytes").expect("seed the victim");
    // A swap that followed this symlink would pour the key material into the
    // victim and report a successful replace.
    let temp = scratch.fresh(".clio-key-swap-planted");
    symlink(&victim, &temp).expect("plant the symlink");

    let held = File::open(&staged).expect("hold the staged key");

    let report = copy_then_swap_at(&held, &destination, &temp);

    assert!(!report.replaced, "{report:?}");
    let failure = report.failure.as_deref().unwrap_or("");
    assert!(failure.contains("could not be staged beside"), "{report:?}");
    assert!(
        failure.contains(&scratch.0.display().to_string()),
        "the failure does not name the staging directory: {report:?}"
    );
    assert_eq!(
        std::fs::read(&victim).expect("the victim survived"),
        b"the victim's bytes"
    );
    let planted = std::fs::symlink_metadata(&temp).expect("the planted entry survived");
    assert!(
        planted.file_type().is_symlink(),
        "the planted symlink was replaced: {planted:?}"
    );
    assert!(!destination.exists(), "the destination was created");
}

#[test]
fn a_swap_with_an_unused_staging_path_replaces_the_destination() {
    let scratch = Scratch::new("swap-absent");
    let staged = staged_key(&scratch.0);
    let expected = std::fs::read(&staged).expect("read the staged key");
    let destination = scratch.join("clio.kms.json");
    let temp = scratch.fresh(".clio-key-swap-free");

    let held = File::open(&staged).expect("hold the staged key");

    let report = copy_then_swap_at(&held, &destination, &temp);

    assert!(!report.is_partial(), "{report:?}");
    assert!(report.replaced);
    assert_eq!(
        std::fs::read(&destination).expect("the replaced key store"),
        expected,
        "the key store is the staged bytes"
    );
    assert!(
        !temp.exists(),
        "the staging copy was consumed by the rename"
    );
}

#[cfg(unix)]
#[test]
fn a_staging_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("staging-mode");
    let path = scratch.join("staging");

    let file = create_staging_file(&path).expect("create the staging file");
    drop(file);

    let mode = std::fs::metadata(&path)
        .expect("stat the staging file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {:o}", mode & 0o777);
}

#[test]
fn a_staged_key_with_damaged_pages_is_reported_and_the_destination_survives() {
    let scratch = Scratch::new("place-key-damaged");
    let staged = damaged_key(&scratch.0);
    let destination = scratch.join("live.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the destination");

    let report = place_staged_key(&staged, &destination);

    assert!(report.is_partial(), "{report:?}");
    assert!(
        report
            .failure
            .as_deref()
            .unwrap_or("")
            .contains("integrity check"),
        "{report:?}"
    );
    assert_eq!(
        std::fs::read(&destination).expect("the destination survived"),
        b"the live key store"
    );
}

/// A directory junction at the staging name is refused, and nothing is
/// created inside its target.
#[cfg(windows)]
#[test]
fn a_junction_reparse_point_at_the_staging_path_is_refused() {
    let scratch = Scratch::new("staging-junction");
    let target = scratch.join("junction-target");
    std::fs::create_dir(&target).expect("create the junction target");
    let planted = scratch.join("planted-swap");
    let done = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&planted)
        .arg(&target)
        .output()
        .expect("run mklink");
    assert!(done.status.success(), "mklink /J failed: {done:?}");

    create_staging_file(&planted).expect_err("a junction is refused");

    assert_eq!(
        std::fs::read_dir(&target).expect("read the target").count(),
        0,
        "nothing is created through the junction"
    );
}
