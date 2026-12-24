// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key-store member of a snapshot: finding
//! the local dev-KMS key store for a resolved database target and reporting
//! how many subjects it holds.
//!
//! ## Owns
//! - `key_member_source`: the key-store file a snapshot should carry, plus
//!   its subject count
//! - The refusal for a key-store path that is not a SQLite key-store database
//! - `snapshot_key_store_into`: the consistent copy of the key store a
//!   snapshot carries
//!
//! ## Does not own
//! - Placing the member in an archive (see `clio-backup`, which carries the
//!   staged copy as it is)
//! - The key store's schema, format-version gate, or row operations (see
//!   `local_kms_db`)
//! - Choosing the key-store path (see `clio-config`'s `kms_path`)
//!
//! ## Boundary
//!
//! Changes to how a snapshot learns about the key store should normally
//! require changes here. Changes to the archive layout should not.
//!
//! Keep this module focused on the snapshot's key-store member.

use crate::local_kms_db::{KmsDb, SQLITE_MAGIC};
use crate::migrate::IntoAmError;
use clio_types::{AmError, ErrorCode};
use rusqlite::OpenFlags;
use std::path::{Path, PathBuf};

/// Bytes read to recognise a SQLite key-store database.
const MAGIC_LEN: usize = 16;

/// The key store a snapshot should carry, and how many subjects it holds.
///
/// `subjects` is a count and nothing else: no subject identifier, no key
/// byte, and no key length leaves this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMemberSource {
    /// Path of the live key-store file. Copy it with
    /// [`snapshot_key_store_into`], never byte for byte.
    pub path: PathBuf,
    /// How many data-subject slots the key store holds: the shared slot of a
    /// subject and each slot a bank has of its own for one. The reserved lexical
    /// blind-index slot and a bank's own slot are key infrastructure, not data
    /// subjects, and are not counted.
    pub subjects: u64,
}

/// Resolve the key-store member for one database target.
///
/// `kms_path` is the already-resolved key-store path (`clio-config`'s
/// `resolve_kms_path`); `None` means the target keeps its keys in process
/// memory, so there is nothing to copy and the caller must report the
/// snapshot as keyless rather than claiming keys it did not capture.
///
/// A missing file is `None` for the same reason: a store nothing has been
/// written to has no key store yet, and a snapshot must not invent one.
///
/// A path that exists but is not a regular file is refused rather than reported
/// as absent. The operator has something on the key-store path, so reporting
/// "no key store" would write an archive that claims its keys are in process
/// memory while their key store sits on disk unread — the one outcome the
/// archive half is forbidden to produce silently.
///
/// The count is read through the store's own accessor, so the key store is
/// never opened a second way, and the file is only ever read — a backup does
/// not migrate, seed, or tighten anything.
///
/// # Errors
/// The key store exists but is unreadable, is not a regular file, is not a
/// SQLite key-store database, or reports an unsupported format version.
pub fn key_member_source(kms_path: Option<&Path>) -> Result<Option<KeyMemberSource>, AmError> {
    let Some(path) = kms_path else {
        return Ok(None);
    };
    if !key_store_is_present(path)? {
        return Ok(None);
    }
    refuse_non_sqlite_store(path)?;
    let mut store = KmsDb::open(path.to_path_buf())?;
    let subjects = store.subject_count()?;
    Ok(Some(KeyMemberSource {
        path: path.to_path_buf(),
        subjects,
    }))
}

/// Copy the key store at `source` to `staged` as one consistent read, and
/// return the copy's size, its lowercase-hex SHA-256, and how many subjects it
/// holds. `recorded` are the slots the copied rows name: a slot of a bank and
/// subject that is not one of them stays out of the copy.
///
/// The key store is a live SQLite database in rollback-journal mode: a commit
/// rewrites its pages in place, so a byte copy taken during a commit can mix
/// pages from two states and still carry the SQLite header. `VACUUM INTO`
/// reads the whole database in one read transaction, which waits out a writer
/// for the store's bounded time, so the copy holds one committed state. The
/// source is opened read-only and is never written.
///
/// `staged` must be absent. It is created owner-only before the copy starts,
/// and every failure removes it.
///
/// # Errors
/// The key store cannot be opened or read in time, `staged` already exists,
/// or the copy or its digest fails.
pub fn snapshot_key_store_into(
    source: &Path,
    staged: &Path,
    recorded: &crate::RecordedSlots,
) -> Result<(u64, String, u64), AmError> {
    let conn = crate::sqlite_path::open_sqlite(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(crate::sqlite::STORE_BUSY_TIMEOUT)
        .am("key store snapshot busy timeout")?;
    let held = crate::sqlite_snapshot::create_staged_target(staged)?;
    let mut staged_copy = crate::sqlite_snapshot::StagedCopy::new(staged);
    // Bound after `staged_copy`, so a failure closes the held target before
    // the cleanup removes it.
    let held = held;
    // The target is bound, not interpolated, so a quote in the path cannot
    // become SQL.
    let target = crate::sqlite_path::resolved_path(staged)?;
    conn.execute("VACUUM INTO ?1", [target.to_string_lossy().as_ref()])
        .am("copy the key store into the staged snapshot")?;
    drop(held);
    drop(conn);
    let subjects = crate::snapshot_slots::keep_recorded_slots(staged, recorded)?;
    let (bytes, sha256) = crate::sqlite_snapshot::digest_file(staged)?;
    staged_copy.release();
    Ok((bytes, sha256, subjects))
}

/// Tell an absent key store from one that is present but cannot be carried.
///
/// `metadata` follows symlinks, so a dangling symlink is still "absent" and
/// keeps its existing meaning; anything the filesystem can see that is not a
/// regular file is a refusal, because the operator put it there.
///
/// # Errors
/// The path cannot be examined, or it exists as something other than a regular
/// file.
fn key_store_is_present(path: &Path) -> Result<bool, AmError> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            format!(
                "the key store at {} exists but is not a regular file, so its bytes cannot be \
                   carried in a snapshot; move it aside or restore the key store, then snapshot again",
                path.display()
            ),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(crate::migrate::map_db_err(
            "reading the key store path",
            error,
        )),
    }
}

/// Refuse a key-store path that does not hold a SQLite key-store database.
///
/// The `.json` in the resolved key-store name is historical: the file is a
/// SQLite database. Copying anything else verbatim would put a foreign
/// document where a key-store database belongs, so this refuses it and leaves
/// the file as it is. A snapshot is a read-only operation and never rewrites
/// the key store to get there.
fn refuse_non_sqlite_store(path: &Path) -> Result<(), AmError> {
    let mut magic = [0u8; MAGIC_LEN];
    let read = match read_magic(path, &mut magic) {
        Ok(read) => read,
        Err(error) => {
            return Err(crate::migrate::map_db_err(
                "reading the key store header",
                error,
            ));
        }
    };
    if read < MAGIC_LEN || magic != SQLITE_MAGIC {
        return Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            format!(
                "the key store at {} is not a SQLite key-store database; move it aside or restore \
                 the key store, then snapshot again",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Read the leading bytes of `path` into `magic`, returning how many arrived.
///
/// One helper for the open and the read, so the caller maps a single io failure
/// instead of two nearly identical ones.
fn read_magic(path: &Path, magic: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    file.read(magic)
}

#[cfg(test)]
#[path = "snapshot_keys_tests.rs"]
mod tests;
