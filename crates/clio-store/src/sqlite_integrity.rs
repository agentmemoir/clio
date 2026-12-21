// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for `sqlite_integrity_ok`, the store's own
//! structural check of a SQLite database file: the check a verify pass and a
//! restore run on a staged copy before trusting it.
//!
//! ## Owns
//! - `sqlite_integrity_ok`: the read-only open and `PRAGMA integrity_check`
//!   a staged copy must pass
//! - `integrity_failure`: the same check's verdict, for a caller that words
//!   its own refusal (the staged key store)
//!
//! ## Does not own
//! - The snapshot copy and its measurement (see `sqlite_snapshot`)
//! - The content digest that survives compaction (see `sqlite_content`)
//! - The store's schema-version stamping and memtree-shape check at open
//!   (see `schema_reshape`, `memtree_schema`)
//!
//! ## Boundary
//!
//! Changes to what makes a copy acceptable should normally require changes
//! here. Changes to how a copy is produced should not.
//!
//! Keep this module focused on the integrity check of a SQLite database file.

use clio_types::{AmError, ErrorCode};
use rusqlite::OpenFlags;
use std::path::{Path, PathBuf};

/// Ask SQLite whether `path` is a structurally valid database.
///
/// This is the store's own integrity check, called by a verify pass on an
/// extracted payload and by a restore on its staged copy. It opens the file
/// read-only and reads `PRAGMA integrity_check`; a damaged payload names the
/// file it could not read and the rows SQLite could not verify.
///
/// The check is deliberately not part of the store lock: it runs on staged
/// copies, which are never the live store, so taking a hold on them would
/// only leave lock files beside files no restore can be running against.
///
/// # Errors
/// The file is missing, cannot be opened as a database, or fails the check.
pub fn sqlite_integrity_ok(path: &Path) -> Result<(), AmError> {
    if !path.is_file() {
        return Err(AmError::new(
            ErrorCode::NotFound,
            format!("no payload at {} to check", path.display()),
        ));
    }
    match integrity_failure(path) {
        None => Ok(()),
        Some(detail) => Err(AmError::new(
            ErrorCode::ArchiveCorrupt,
            format!(
                "the payload at {} is not a valid SQLite database: {detail}",
                path.display()
            ),
        )),
    }
}

/// Why SQLite cannot vouch for the database at `path`, or `None` when its
/// `PRAGMA integrity_check` passes. The file is opened read-only.
///
/// A copy whose header names WAL mode makes even a read-only open create
/// `-wal` and `-shm` beside it. The check removes the sidecars it created, so
/// nothing it made outlives the staged copy it was asked about.
pub(crate) fn integrity_failure(path: &Path) -> Option<String> {
    let created: Vec<PathBuf> = ["-wal", "-shm"]
        .iter()
        .map(|suffix| crate::restore_swap::sidecar_path(path, suffix))
        .filter(|sidecar| sidecar.symlink_metadata().is_err())
        .collect();
    let verdict = read_only_verdict(path);
    for sidecar in created {
        let _ = std::fs::remove_file(sidecar);
    }
    verdict
}

/// The verdict itself; the connection is closed when this returns.
fn read_only_verdict(path: &Path) -> Option<String> {
    let conn = match crate::sqlite_path::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => conn,
        Err(error) => return Some(format!("it cannot be opened: {}", error.message)),
    };
    match conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)) {
        Ok(verdict) if verdict == "ok" => None,
        Ok(verdict) => Some(verdict),
        Err(error) => Some(format!("the integrity check could not run: {error}")),
    }
}

#[cfg(test)]
#[path = "sqlite_integrity_tests.rs"]
mod tests;
