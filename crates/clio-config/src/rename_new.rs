// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for giving a finished file its final name on a
//! filesystem without hard links, only while that name is free.
//!
//! ## Owns
//! - `rename_new`: the rename that keeps a file already at the final name
//! - The hold that serializes it where the filesystem has no such rename
//!
//! ## Does not own
//! - Writing and syncing the finished file, and trying a hard link first (see
//!   `secret_key_file` and `clio-store`'s `local_kms_migrate`)
//! - The lock file itself (see `auth_tokens_lock`)
//!
//! ## Boundary
//!
//! Changes to how a finished file takes a free name without a hard link should
//! normally require changes here. Changes to what the file holds should not.
//!
//! Keep this module focused on the rename that never replaces.

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::auth_tokens_lock::ExclusiveHold;

/// How long one rename waits for another run that is naming the same file.
const HOLD_WAIT: Duration = Duration::from_secs(5);

/// Rename `staged` to `path` only when nothing is at `path`.
///
/// `path` appears with its whole content or not at all, and `staged` stays when
/// the rename fails. The kernel decides whether the name is free where the
/// filesystem supports that. FAT and exFAT on macOS support neither that rename
/// nor hard links, so there the check and the rename run under an exclusive hold
/// that every caller of this function takes.
///
/// # Errors
/// `AlreadyExists` when any entry is at `path`, a link included; otherwise the
/// hold cannot be taken or the rename fails.
pub fn rename_new(staged: &Path, path: &Path) -> io::Result<()> {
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
///
/// The hold has its own name, because a caller can already have the hold on
/// `path` itself.
fn rename_new_under_hold(staged: &Path, path: &Path) -> io::Result<()> {
    let mut held = path.as_os_str().to_owned();
    held.push(".publish");
    let _hold = ExclusiveHold::acquire_for(
        Path::new(&held),
        HOLD_WAIT,
        "new file",
        "Clio run that is creating it",
    )
    .map_err(|err| io::Error::other(err.message))?;
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => fs::rename(staged, path),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
#[path = "rename_new_tests.rs"]
mod tests;
