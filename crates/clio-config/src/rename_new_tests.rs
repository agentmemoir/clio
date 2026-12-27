// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for unit-testing the rename that gives a finished
//! file a free name.
//!
//! ## Owns
//! - A free name is taken, and a taken name keeps its file
//! - One winner among concurrent callers
//!
//! ## Does not own
//! - The callers that try a hard link first (see `secret_key_file_write_tests`
//!   and `clio-store`'s `local_kms_migrate_tests`)
//!
//! ## Boundary
//!
//! Changes to the rename's behavior should normally require changes here.
//! Changes to what a caller publishes should not require changes here.
//!
//! Keep this module focused on the rename that never replaces.

use super::*;
use crate::sync_key_test_support::TempDir;

type Rename = fn(&Path, &Path) -> io::Result<()>;

/// The public entry, and the path a filesystem without that rename takes.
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
