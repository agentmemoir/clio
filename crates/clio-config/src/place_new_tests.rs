// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for unit-testing the placement that gives a
//! finished file a free name.
//!
//! ## Owns
//! - A free name is taken, and a taken name keeps its file
//! - One winner among concurrent callers
//! - Which staged name is removed, and the hold on a directory's names
//!
//! ## Does not own
//! - The callers that try a hard link first (see `secret_key_file_write_tests`
//!   and `clio-store`'s `local_kms_migrate_tests`)
//!
//! ## Boundary
//!
//! Changes to the placement's behavior should normally require changes here.
//! Changes to what a caller publishes should not require changes here.
//!
//! Keep this module focused on the placement that never replaces.

use super::*;
use crate::sync_key_test_support::TempDir;

type Rename = fn(&Path, &Path) -> io::Result<()>;

/// The rename, and the path a filesystem without a rename that keeps a file takes.
const RENAMES: [(&str, Rename); 2] = [
    ("rename-new", rename_new),
    ("rename-new-held", rename_new_under_hold),
];

#[test]
fn a_free_name_gets_the_whole_file() {
    for (tag, rename) in RENAMES {
        let dir = TempDir::new(tag);
        let (staged, path) = (dir.join("staged"), dir.join("final"));
        fs::write(&staged, b"whole").expect("the staged file");

        rename(&staged, &path).expect("the name is free");

        assert_eq!(fs::read(&path).expect("the file"), b"whole", "{tag}");
        assert!(!staged.exists(), "{tag}: the staged name is gone");
    }
}

#[test]
fn a_taken_name_keeps_its_file() {
    for (tag, rename) in RENAMES {
        let dir = TempDir::new(&format!("{tag}-taken"));
        let (staged, path) = (dir.join("staged"), dir.join("final"));
        fs::write(&staged, b"second").expect("the staged file");
        fs::write(&path, b"first").expect("the existing file");

        let err = rename(&staged, &path).expect_err("the name is taken");

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{tag}");
        assert_eq!(fs::read(&path).expect("the file"), b"first", "{tag}");
        assert!(staged.exists(), "{tag}: the staged file stays");
    }
}

/// A hard link that a filesystem does not support.
fn no_links(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[test]
fn a_link_or_a_taken_name_leaves_no_staged_file() {
    let dir = TempDir::new("place-new-staged");
    let path = dir.join("final");
    let staged = dir.join("staged");
    fs::write(&staged, b"first").expect("the staged file");
    // The copy stands in for the link: it leaves the staged name in place.
    place_new(&staged, &path, |from, to| fs::copy(from, to).map(drop)).expect("placed");
    assert!(!staged.exists(), "the staged name is removed after a link");

    fs::write(&staged, b"second").expect("the staged file");
    let err = place_new(&staged, &path, no_links).expect_err("the name is taken");
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert!(
        !staged.exists(),
        "the staged name is removed after a failure"
    );
    assert_eq!(fs::read(&path).expect("the file"), b"first");
}

#[test]
fn a_file_put_at_the_staged_name_after_the_rename_stays() {
    let dir = TempDir::new("place-new-reused");
    let (staged, path) = (dir.join("staged"), dir.join("final"));
    fs::write(&staged, b"mine").expect("the staged file");

    place_by(&staged, &path, no_links, |from, to| {
        rename_new(from, to)?;
        fs::write(from, b"another run's")
    })
    .expect("placed");

    assert_eq!(fs::read(&path).expect("the file"), b"mine");
    assert_eq!(fs::read(&staged).expect("kept"), b"another run's");
}

#[test]
fn files_in_one_directory_share_one_lock_file() {
    let dir = TempDir::new("place-new-one-lock");
    for name in ["backup-1", "backup-2"] {
        let staged = dir.join("staged");
        fs::write(&staged, name).expect("the staged file");
        rename_new_under_hold(&staged, &dir.join(name)).expect("the name is free");
    }

    let mut names: Vec<_> = fs::read_dir(dir.path())
        .expect("list")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    names.sort_unstable();
    assert_eq!(names, [".clio-publish.lock", "backup-1", "backup-2"]);
}

#[cfg(unix)]
#[test]
fn a_hold_that_cannot_be_taken_places_nothing() {
    let dir = TempDir::new("place-new-no-hold");
    let (staged, path) = (dir.join("staged"), dir.join("final"));
    fs::write(&staged, b"whole").expect("the staged file");
    let lock = dir.join(".clio-publish.lock");
    std::os::unix::fs::symlink(dir.join("elsewhere"), &lock).expect("block the lock file");

    let err = rename_new_under_hold(&staged, &path).expect_err("there is no hold");

    assert!(err.to_string().contains(".clio-publish.lock"), "{err}");
    assert!(!path.exists(), "nothing took the name");
    assert!(!dir.join("elsewhere").exists(), "the link is not followed");
}

#[test]
fn concurrent_callers_have_one_winner() {
    for (tag, rename) in RENAMES {
        let dir = TempDir::new(&format!("{tag}-race"));
        let path = dir.join("final");
        let start = std::sync::Barrier::new(4);
        let winners: Vec<String> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..4)
                .map(|run| {
                    let (staged, path, start) = (dir.join(&format!("staged-{run}")), &path, &start);
                    scope.spawn(move || {
                        let text = format!("run {run}");
                        fs::write(&staged, &text).expect("the staged file");
                        start.wait();
                        rename(&staged, path).ok().map(|()| text)
                    })
                })
                .collect();
            runs.into_iter()
                .filter_map(|run| run.join().expect("the run ends"))
                .collect()
        });

        assert_eq!(winners.len(), 1, "{tag}: {winners:?}");
        let kept = fs::read_to_string(&path).expect("the file");
        assert_eq!(kept, winners[0], "{tag}: the winner's file is kept");
    }
}

#[test]
fn a_held_directory_is_a_refusal() {
    let dir = TempDir::new("place-new-held-directory");
    let path = dir.join("final");
    let _held = hold_directory_names(&path).expect("the first run takes the hold");

    let err = hold_directory_names(&path).expect_err("the second run waits, then refuses");

    assert!(err.is_refusal(), "a held lock is a refusal: {err}");
}
