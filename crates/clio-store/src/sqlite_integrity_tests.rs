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

/// A copy whose header names WAL mode makes a read-only open create `-wal`
/// and `-shm`; the check removes them, so no sidecar is left beside a staged
/// payload or key store once it is gone.
#[test]
fn a_wal_mode_copy_leaves_no_sidecar_behind() {
    let dir = crate::test_unique::scratch_dir("clio-sqlite-integrity-wal");
    let copy = dir.join("staged.db");
    let conn = Connection::open(&copy).expect("create");
    let mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .expect("wal mode");
    assert_eq!(mode, "wal");
    conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY);")
        .expect("fill");
    drop(conn);
    let sidecar = |suffix: &str| dir.join(format!("staged.db{suffix}"));
    assert!(!sidecar("-wal").exists() && !sidecar("-shm").exists());

    assert!(sqlite_integrity_ok(&copy).is_ok());
    assert!(integrity_failure(&copy).is_none());

    for suffix in ["-wal", "-shm"] {
        assert!(!sidecar(suffix).exists(), "{suffix} left beside the copy");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
