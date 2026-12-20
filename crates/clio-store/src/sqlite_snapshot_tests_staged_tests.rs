// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how the snapshot creates its staged
//! file: owner-only before `VACUUM INTO` writes into it, and never through an
//! entry already at the path.
//!
//! ## Owns
//! - The held-writer fixture and the staged-file mode and symlink assertions
//!
//! ## Does not own
//! - The copy, the digest, and the table counts (`sqlite_snapshot`)
//! - What a failed snapshot leaves behind (see `sqlite_snapshot_fault_tests`)
//!
//! ## Boundary
//!
//! Keep this file focused on the staged file's creation.

use super::*;

/// Open `path` as a rollback-journal database whose open transaction has
/// spilled into the file, so a reader waits until the writer rolls back.
fn spilled_writer(path: &Path) -> rusqlite::Connection {
    let writer = rusqlite::Connection::open(path).expect("open the database");
    writer
        .execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA cache_size = 2;
             CREATE TABLE IF NOT EXISTS pad (body BLOB NOT NULL);
             BEGIN IMMEDIATE;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000)
             INSERT INTO pad (body) SELECT randomblob(200) FROM n;",
        )
        .expect("hold a spilled write transaction");
    writer
}

/// Run `snapshot` while a writer holds `source`, and return the staged
/// path's mode as seen while the copy waits, or `None` when nothing is there.
#[cfg(unix)]
fn staged_mode_while_waiting(
    source: &Path,
    staged: &Path,
    snapshot: fn(&Path, &Path) -> bool,
) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let writer = spilled_writer(source);
    let (source_path, staged_path) = (source.to_path_buf(), staged.to_path_buf());
    let copy = std::thread::spawn(move || snapshot(&source_path, &staged_path));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let mode = std::fs::metadata(staged)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777);
    writer.execute_batch("ROLLBACK;").expect("roll back");
    assert!(
        copy.join().expect("the copy thread finished"),
        "the copy succeeded"
    );
    mode
}

/// The staged copy is owner-only from its creation: it exists at mode 0600
/// before `VACUUM INTO` writes any store page into it.
#[cfg(unix)]
#[test]
fn the_staged_copy_is_owner_only_while_the_copy_runs() {
    let scratch = Scratch::new("mode-window");
    let source = scratch.join("plain.db");
    let staged = scratch.join("staged.db");

    let mode = staged_mode_while_waiting(&source, &staged, |source, staged| {
        snapshot_sqlite_into(source, staged).is_ok()
    });

    assert_eq!(mode, Some(0o600), "the staged path while the copy waits");
}

/// A symlink planted at the staged path is refused, and nothing is written
/// where it points.
#[cfg(unix)]
#[test]
fn a_symlink_at_the_staged_path_is_refused() {
    let scratch = Scratch::new("symlink");
    let source = scratch.join("clio.db");
    populated_store(&source, 1);
    let elsewhere = scratch.join("elsewhere.db");
    let staged = scratch.join("staged.db");
    std::os::unix::fs::symlink(&elsewhere, &staged).expect("plant a symlink");

    let error = snapshot_sqlite_into(&source, &staged).expect_err("a symlink is refused");

    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(!elsewhere.exists(), "nothing was written through the link");
    assert!(
        std::fs::symlink_metadata(&staged)
            .expect("the link survived")
            .is_symlink(),
        "the planted link is left as it was"
    );
}

/// On Windows the staged create does not follow a link planted at the staged
/// path, so `VACUUM INTO` never writes where it points.
#[cfg(windows)]
#[test]
fn a_reparse_point_at_the_staged_path_is_refused() {
    let scratch = Scratch::new("reparse-point");
    let source = scratch.join("clio.db");
    populated_store(&source, 1);
    let elsewhere = scratch.join("elsewhere.db");
    let staged = scratch.join("staged.db");
    std::os::windows::fs::symlink_file(&elsewhere, &staged).expect("plant a link");

    let error = snapshot_sqlite_into(&source, &staged).expect_err("a link is refused");

    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(!elsewhere.exists(), "nothing was written through the link");
}

/// SQLite's own open of the target still succeeds while the staged file is
/// held without delete sharing.
#[cfg(windows)]
#[test]
fn a_snapshot_fills_the_held_staged_target_reparse_point_guard() {
    let scratch = Scratch::new("held-target");
    let source = scratch.join("clio.db");
    populated_store(&source, 1);
    let staged = scratch.join("staged.db");

    snapshot_sqlite_into(&source, &staged).expect("the copy completes");

    let size = std::fs::metadata(&staged).expect("the staged copy").len();
    assert!(size > 0, "VACUUM INTO wrote the copy");
}
