// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for counting the keys a restore takes out of the
//! key store in place.
//!
//! ## Owns
//! - `live_keys_not_in`, the usable keys the archive's key store does not hold
//!
//! ## Does not own
//! - The replacement of the key store (`restore_key_swap`)
//! - The text a person reads (the CLI)
//!
//! ## Boundary
//!
//! Changes to which keys count as removed by a restore should normally require
//! changes here. Changes to how the key store is replaced should not.
//!
//! Keep this module focused on comparing two key stores.

use crate::migrate::IntoAmError;
use crate::snapshot_slots::texts;
use clio_types::AmError;
use rusqlite::OpenFlags;
use std::collections::BTreeSet;
use std::path::Path;

/// How many keys the key store at `live` can use that the one at `staged`
/// cannot. A key store that does not exist yet has none.
///
/// # Errors
/// One of the two cannot be read, or has a format this Clio does not read.
pub fn live_keys_not_in(staged: &Path, live: &Path) -> Result<usize, AmError> {
    if !live.try_exists().am("look for the key store in place")? {
        return Ok(0);
    }
    Ok(usable(live)?.difference(&usable(staged)?).count())
}

/// The slots of one key store that hold a key. A destroyed key leaves its slot
/// without one.
fn usable(path: &Path) -> Result<BTreeSet<String>, AmError> {
    let conn = crate::sqlite_path::open_sqlite(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(crate::sqlite::STORE_BUSY_TIMEOUT)
        .am("wait for the key store")?;
    crate::local_kms_schema::check_format_version(&conn)?;
    texts(
        &conn,
        "SELECT subject_id FROM slots WHERE key_b64 IS NOT NULL",
    )
}

#[cfg(test)]
#[path = "restore_key_count_tests.rs"]
mod restore_key_count_tests;
