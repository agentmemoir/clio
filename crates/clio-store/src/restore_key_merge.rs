// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for putting the keys of an archive into a key
//! store that is already in place.
//!
//! ## Owns
//! - `KeyMerge`, prepared before a restore replaces anything and applied after
//! - The rule for each slot: a slot that only the key store in place has stays,
//!   a slot destroyed there stays destroyed, and every other one is the archive's
//! - Which key store in place can be kept, and which one a restore replaces
//! - `slots`, the slot rows of one key store
//!
//! ## Does not own
//! - The hold and the replacement of a key store that cannot be kept
//!   (`restore_key_swap`)
//! - The schema and the format versions (`local_kms_schema`)
//!
//! ## Boundary
//!
//! Changes to which keys a key store holds after a restore should normally
//! require changes here. Changes to how a file is placed should not.
//!
//! Keep this module focused on merging one key store into another.

use crate::local_kms_db::{BANK_TAG_READ, SQLITE_MAGIC};
use crate::local_kms_schema::{check_format_version, init_schema, raise_format_version};
use crate::migrate::{IntoAmError, map_db_err};
use clio_types::AmError;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// The slots of a key store by name: the version, and the sealed key or `None`
/// for a destroyed one.
pub(crate) type Slots = BTreeMap<String, (u32, Option<String>)>;

/// Writes one archived slot. A slot destroyed in place is left as it is.
const PUT_SLOT: &str = "INSERT INTO slots (subject_id, version, key_b64) VALUES (?1, ?2, ?3) \
     ON CONFLICT(subject_id) DO UPDATE SET version = excluded.version, key_b64 = excluded.key_b64 \
     WHERE slots.key_b64 IS NOT NULL";

/// The keys of an archive and the key store in place that takes them.
pub(crate) struct KeyMerge {
    in_place: Connection,
    slots: Slots,
    tag: Option<String>,
}

/// A slot names its subject, so the debug form tells only how many there are.
impl std::fmt::Debug for KeyMerge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeyMerge({})", self.slots.len())
    }
}

impl KeyMerge {
    /// Read the archive's keys at `staged` and open the key store at
    /// `destination`, or give `None` when no key store there can be kept: there
    /// is none, or it is damaged. Nothing is written to either.
    ///
    /// # Errors
    /// One of the two is a key store of a format this Clio does not read, or
    /// cannot be read for a reason other than damage, such as a lock.
    pub(crate) fn prepare(staged: &Path, destination: &Path) -> Result<Option<Self>, AmError> {
        let Some(in_place) = open_sound(destination)? else {
            return Ok(None);
        };
        let archive = crate::sqlite_path::open_sqlite(staged, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_format_version(&archive)?;
        Ok(Some(Self {
            in_place,
            slots: slots(&archive)?,
            tag: archive
                .query_row(BANK_TAG_READ, [], |row| row.get(0))
                .optional()
                .am("read the slot tag of the archive's key store")?,
        }))
    }

    /// Write the archive's keys in one transaction.
    ///
    /// The restored database computes slot names from the archive's tag, so that
    /// tag becomes the one of the key store.
    ///
    /// # Errors
    /// The key store in place cannot be written. It is then unchanged.
    pub(crate) fn apply(&self) -> Result<(), AmError> {
        init_schema(&self.in_place)?;
        let tx = Transaction::new_unchecked(&self.in_place, TransactionBehavior::Immediate)
            .am("lock the key store in place")?;
        raise_format_version(&tx)?;
        for (name, (version, key)) in &self.slots {
            tx.execute(PUT_SLOT, params![name, version, key])
                .am("write an archived key slot")?;
        }
        if let Some(tag) = &self.tag {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('bank_slot_tag', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [tag],
            )
            .am("write the archived slot tag")?;
        }
        tx.commit().am("commit the archived keys")
    }
}

/// Every slot of the key store of `conn`.
///
/// # Errors
/// The slots cannot be read.
pub(crate) fn slots(conn: &Connection) -> Result<Slots, AmError> {
    conn.prepare("SELECT subject_id, version, key_b64 FROM slots")
        .am("prepare the slot read")?
        .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))
        .am("read the slots")?
        .collect::<Result<_, _>>()
        .am("read a slot")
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
                "the key store in place at {} cannot take the archive's keys: {}; move it away to \
                 restore without the keys it holds",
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
#[path = "restore_key_merge_tests.rs"]
mod restore_key_merge_tests;
