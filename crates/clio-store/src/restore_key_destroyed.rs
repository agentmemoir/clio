// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the destroyed keys of the key store that a
//! restore replaces: they are destroyed in the key store that takes its place.
//!
//! ## Owns
//! - `carry_destroyed`, run before a restore replaces anything
//! - Which key store in place is read, which one is damaged and only replaced,
//!   and which one refuses the restore
//!
//! ## Does not own
//! - The hold and the replacement of the key store (`restore_key_swap`)
//! - The schema and the format versions (`local_kms_schema`)
//!
//! ## Boundary
//!
//! Changes to what a replaced key store passes on should normally require
//! changes here. Changes to how a file is placed should not.
//!
//! Keep this module focused on the destroyed keys of a replaced key store.

use crate::local_kms_db::{SQLITE_MAGIC, shred_slot};
use crate::local_kms_schema::{check_format_version, raise_format_version};
use crate::migrate::{IntoAmError, map_db_err};
use crate::snapshot_slots::texts;
use clio_types::AmError;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::io::Read;
use std::path::Path;

/// Destroy in the key store at `staged` every slot that is destroyed in the one
/// at `destination`, also a slot that `staged` does not have.
///
/// The connection returned holds the write lock of the key store at
/// `destination`, so no other process destroys a key there until it is dropped.
/// It is `None` when nothing can be read there: there is no key store, or it is
/// damaged.
///
/// # Errors
/// One of the two has a format this Clio does not read, or cannot be read for a
/// reason other than damage, such as a lock, or `staged` cannot be written.
pub(crate) fn carry_destroyed(
    staged: &Path,
    destination: &Path,
) -> Result<Option<Connection>, AmError> {
    let Some(in_place) = open_sound(destination)? else {
        return Ok(None);
    };
    in_place
        .execute_batch("BEGIN IMMEDIATE")
        .am("lock the key store in place")?;
    let destroyed = texts(
        &in_place,
        "SELECT subject_id FROM slots WHERE key_b64 IS NULL",
    )?;
    let mut archive = crate::sqlite_path::open_sqlite(staged, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    check_format_version(&archive)?;
    if !destroyed.is_empty() {
        // The journal stays in memory, so no key bytes reach a second file.
        archive
            .execute_batch("PRAGMA journal_mode = MEMORY; PRAGMA secure_delete = ON;")
            .am("prepare the staged key store")?;
        let tx = archive
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .am("lock the staged key store")?;
        raise_format_version(&tx)?;
        for slot in &destroyed {
            shred_slot(&tx, slot)?;
        }
        tx.commit().am("commit the destroyed keys")?;
    }
    Ok(Some(in_place))
}

/// Open the key store at `path`, or give `None` when there is no file or the
/// file is no sound SQLite database.
///
/// The connection can write, because only such a one rolls back the journal that
/// a stopped process left beside the file.
fn open_sound(path: &Path) -> Result<Option<Connection>, AmError> {
    let regular = std::fs::symlink_metadata(path).is_ok_and(|entry| entry.file_type().is_file());
    if !regular {
        return Ok(None);
    }
    let unread = |error| map_db_err("reading the key store in place", error);
    let mut head = Vec::new();
    clio_config::open_read_no_follow(path)
        .and_then(|file| file.take(16).read_to_end(&mut head))
        .map_err(|error| map_db_err("reading the key store in place", error))?;
    if head != SQLITE_MAGIC {
        return Ok(None);
    }
    let conn = crate::sqlite_path::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(crate::sqlite::STORE_BUSY_TIMEOUT)
        .map_err(unread)?;
    match conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)) {
        Ok(verdict) if verdict == "ok" => {}
        Ok(_) => return Ok(None),
        Err(error) if is_damage(&error) => return Ok(None),
        Err(error) => return Err(unread(error)),
    }
    check_format_version(&conn).map_err(|error| {
        AmError::new(
            error.code,
            format!(
                "the key store in place at {} cannot be replaced: {}; move it away to restore without \
                 what it holds",
                path.display(),
                error.message
            ),
        )
    })?;
    Ok(Some(conn))
}

/// Whether SQLite reports the file itself as damaged.
fn is_damage(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(
        error.sqlite_error_code(),
        Some(DatabaseCorrupt | NotADatabase)
    )
}

#[cfg(test)]
#[path = "restore_key_destroyed_tests.rs"]
mod restore_key_destroyed_tests;
