// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the timestamped backup of a harness config
//! file before Clio edits it: a copy beside the source that appears under its
//! backup name only with its whole, synced content.
//!
//! ## Owns
//! - Timestamped same-directory backup of a config before it is edited, linked
//!   in only once it is whole and synced, so an existing entry or a planted
//!   symlink can never be followed or overwritten, and given the source's mode
//!   before it is linked in so the copy is never readable by anyone the source
//!   is not
//!
//! ## Does not own
//! - Deciding whether an edit happens, or making the edit; see
//!   `agent_harness_write`
//!
//! ## Boundary
//!
//! Changes to how a backup is named, created, or filled should require changes
//! here. Changes to the edit that follows a backup should not.

use super::{WriteError, file_name, io_error, unix_nanos};
use clio_config::error::{AmError, ErrorCode};
use std::fs;
use std::path::{Path, PathBuf};

/// Back up `path` beside itself as `<name>.clio-backup-<unix_nanos>`.
///
/// Returns `Ok(None)` when there is no file to back up. The backup keeps the
/// source's bytes and permission bits, and is given those bits before it is
/// linked in, so it is never readable by anyone the source is not, not even
/// while it is being written. It is linked in exclusively: any entry already
/// holding the stamped name, whatever its type, makes the backup fail, so the
/// bytes are never written through a link and an existing entry is never
/// overwritten, even by a second backup stamped in the same nanosecond.
///
/// # Errors
/// The backup cannot be read, written, synced or linked in, or an entry already
/// exists at the stamped name.
pub(crate) fn backup_file(path: &Path) -> Result<Option<PathBuf>, WriteError> {
    backup_file_at(path, unix_nanos())
}

/// Back up `path` under the stamp `nanos` rather than the clock's.
///
/// The stamp is `backup_file`'s only input that cannot be observed before the
/// call, so it is taken as a parameter and the name it builds can be known in
/// advance. Nothing else differs from `backup_file`: the same name is built
/// beside the source, the same exclusive link-in runs, and the same `Ok(None)`
/// applies when there is no file. This is the seam that lets a test plant an
/// entry at the exact name the shipped path will choose and watch the shipped
/// path refuse it; a test that had to guess the clock's stamp could only ever
/// exercise a fresh name.
///
/// Visible to the parent module only, so its tests can drive it: a stamp is not
/// part of the caller's contract, and `backup_file` is the entry point they get.
pub(super) fn backup_file_at(path: &Path, nanos: u128) -> Result<Option<PathBuf>, WriteError> {
    if !path.exists() {
        return Ok(None);
    }
    let name = file_name(path);
    let target = path.with_file_name(format!("{name}.clio-backup-{nanos}"));
    write_backup(path, &target)?;
    Ok(Some(target))
}

/// Copy `source` to `target`, which must not already exist, keeping the
/// source's permission bits.
///
/// The source is opened once and its permission bits are read from that
/// descriptor, so the bits written onto the backup are the bits of the file the
/// bytes came from, never those of a path resolved again later. The copy is
/// staged beside `target` owner-only, filled, given those bits and synced, and
/// only then linked in under `target`, so the name holds the whole copy or
/// nothing. The link fails when `target` exists, whatever its type and whether
/// or not a symlink resolves, so an existing entry is never overwritten or
/// followed. A failure removes the staged copy and leaves no entry at `target`.
pub(super) fn write_backup(source: &Path, target: &Path) -> Result<(), WriteError> {
    let mut from = fs::File::open(source).map_err(|e| io_error("back up", source, &e))?;
    let permissions = from
        .metadata()
        .map_err(|e| io_error("back up", source, &e))?
        .permissions();
    clio_config::secret_key_file::publish_new(
        target,
        |file| {
            std::io::copy(&mut from, file)?;
            file.set_permissions(permissions)
        },
        backup_error,
    )
    .map_err(|err| WriteError::Io {
        detail: err.message,
    })
}

/// A backup that could not be written, named with the path it concerns.
fn backup_error(path: &Path, action: &str, err: &std::io::Error) -> AmError {
    AmError::new(
        ErrorCode::Internal,
        format!("failed to {action} {}: {err}", path.display()),
    )
}

#[cfg(test)]
#[path = "agent_harness_write_backup_unit_tests.rs"]
mod tests;
