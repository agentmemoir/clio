// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the SQLite integrity check.
//!
//! ## Owns
//! - The verdicts for a sound, a foreign and a missing file
//!
//! ## Does not own
//! - The restore refusals that use the check (see `restore_swap_tests`)
//!
//! ## Boundary
//!
//! Keep this file focused on `sqlite_integrity`.

use super::*;
use rusqlite::Connection;

#[test]
fn a_sound_database_passes_and_a_foreign_or_missing_file_does_not() {
    let dir = crate::test_unique::scratch_dir("clio-sqlite-integrity");
    let sound = dir.join("sound.db");
    Connection::open(&sound)
        .expect("create")
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY);")
        .expect("fill");
    let foreign = dir.join("foreign.db");
    std::fs::write(&foreign, b"this is not a database").expect("write");

    assert!(sqlite_integrity_ok(&sound).is_ok());
    assert_eq!(
        sqlite_integrity_ok(&foreign).expect_err("foreign").code,
        ErrorCode::ArchiveCorrupt
    );
    assert_eq!(
        sqlite_integrity_ok(&dir.join("absent.db"))
            .expect_err("missing")
            .code,
        ErrorCode::NotFound
    );
    let _ = std::fs::remove_dir_all(&dir);
}
