// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for giving a finished file its final name, only
//! while that name is free.
//!
//! ## Owns
//! - `place_new`: the link, or the rename that keeps a file already at the name
//! - The removal of the staged name, only while it is still this run's file
//! - `hold_directory_names`: the hold on the names of one directory, for a
//!   filesystem where the kernel cannot decide whether a name is free
//!
//! ## Does not own
//! - Writing and syncing the finished file (see `secret_key_file` and
//!   `clio-store`'s `local_kms_migrate`)
//! - Replacing a key store on a restore (see `clio-store`'s `restore_key_swap`)
//! - The lock file itself (see `auth_tokens_lock`)
//!
//! ## Boundary
//!
//! Changes to how a finished file takes a free name should normally require
//! changes here. Changes to what the file holds should not.
//!
//! Keep this module focused on the placement that never replaces.

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::auth_tokens_lock::ExclusiveHold;
use crate::error::AmError;

/// How long one run waits for another run that is naming a file in the same
/// directory.
const HOLD_WAIT: Duration = Duration::from_secs(5);

/// What the lock file of a directory's names is named after.
const HOLD_NAME: &str = ".clio-publish";

/// Give the finished file `staged` the name `path`, only when nothing is there.
///
/// `link` is the hard link. Where it is not possible, the file is renamed
/// instead. `path` appears with its whole content or not at all. The staged name
/// is gone afterwards: a link and a failure leave this run's file there, so it is
/// removed. A rename frees the name, and another run can take it at once, so
/// after a rename the name is left alone.
///
/// # Errors
/// `AlreadyExists` when any entry is at `path`, a link included; otherwise the
/// rename or its hold failed.
pub fn place_new(
    staged: &Path,
    path: &Path,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    place_by(staged, path, link, rename_new)
}

/// [`place_new`] with the rename as a parameter, so a test can act right after it.
fn place_by(
    staged: &Path,
    path: &Path,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let placed = match link(staged, path) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => match rename(staged, path) {
            Ok(()) => return Ok(()),
            failed => failed,
        },
        linked => linked,
    };
    let _ = fs::remove_file(staged);
    placed
}

/// Rename `staged` to `path` only when nothing is at `path`.
///
/// The kernel decides whether the name is free where the filesystem supports
/// that. FAT and exFAT on macOS support neither that rename nor hard links, so
/// there the check and the rename run under [`hold_directory_names`].
fn rename_new(staged: &Path, path: &Path) -> io::Result<()> {
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        match renameat_with(CWD, staged, CWD, path, RenameFlags::NOREPLACE) {
            // The filesystem or the kernel has no rename that keeps a file.
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {}
            renamed => return Ok(renamed?),
        }
    }
    rename_new_under_hold(staged, path)
}

/// Check that `path` is free and rename `staged` to it, under one hold.
fn rename_new_under_hold(staged: &Path, path: &Path) -> io::Result<()> {
    let _hold = hold_directory_names(path).map_err(|err| io::Error::other(err.message))?;
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => fs::rename(staged, path),
        Err(err) => Err(err),
    }
}

/// The exclusive hold on the names in the directory of `path`.
///
/// One lock file serves the whole directory, so files with dated names do not
/// leave one lock file each. It is not the lock file of any one file, because a
/// caller can already have the hold on `path` itself. A run that replaces a file
/// other runs create with [`place_new`] takes it too.
///
/// # Errors
/// The lock file cannot be opened or locked, or another run keeps the hold.
pub fn hold_directory_names(path: &Path) -> Result<ExclusiveHold, AmError> {
    ExclusiveHold::acquire_for(
        &path.with_file_name(HOLD_NAME),
        HOLD_WAIT,
        "new file",
        "Clio run that is creating a file there",
    )
}

#[cfg(test)]
#[path = "place_new_tests.rs"]
mod tests;
