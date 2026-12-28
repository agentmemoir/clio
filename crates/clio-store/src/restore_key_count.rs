// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for counting what a restore does to the keys of
//! the key store in place.
//!
//! ## Owns
//! - `KeyChanges` and `key_changes`, the keys that stay, the ones the archive
//!   replaces, and the archived ones that are destroyed in place
//!
//! ## Does not own
//! - The write of the archive's keys (`restore_key_merge`)
//! - The text a person reads (the CLI)
//!
//! ## Boundary
//!
//! Changes to how a restore's effect on a key store is counted should normally
//! require changes here. Changes to the write itself should not.
//!
//! Keep this module focused on comparing two key stores.

use crate::migrate::IntoAmError;
use crate::restore_key_merge::{Slots, slots};
use clio_types::AmError;
use rusqlite::OpenFlags;
use std::path::Path;

/// What a restore does to the keys of the key store in place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyChanges {
    /// Usable keys in place under a name the archive does not hold. They stay.
    pub not_in_archive: usize,
    /// Usable keys in place that the archive holds differently, as another key
    /// or as a destroyed one. The archive's replaces them.
    pub replaced: usize,
    /// Usable keys of the archive that are destroyed in place. They stay
    /// destroyed.
    pub stay_destroyed: usize,
}

/// Compare the archive's key store at `staged` with the one at `live`. A key
/// store that does not exist yet has no keys.
///
/// # Errors
/// One of the two cannot be read.
pub fn key_changes(staged: &Path, live: &Path) -> Result<KeyChanges, AmError> {
    let mut changes = KeyChanges::default();
    if !live.try_exists().am("look for the key store in place")? {
        return Ok(changes);
    }
    let (archived, in_place) = (read(staged)?, read(live)?);
    for (name, (_, key)) in &in_place {
        match (key, archived.get(name)) {
            (Some(_), None) => changes.not_in_archive += 1,
            (Some(key), Some((_, other))) if other.as_ref() != Some(key) => changes.replaced += 1,
            (None, Some((_, Some(_)))) => changes.stay_destroyed += 1,
            _ => {}
        }
    }
    Ok(changes)
}

/// The slots of the key store at `path`.
fn read(path: &Path) -> Result<Slots, AmError> {
    let conn = crate::sqlite_path::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(crate::sqlite::STORE_BUSY_TIMEOUT)
        .am("wait for the key store")?;
    slots(&conn)
}

#[cfg(test)]
#[path = "restore_key_count_tests.rs"]
mod restore_key_count_tests;
