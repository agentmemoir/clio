// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Windows SQLite VFS that opens every
//! named file, the database and its sidecars, with no link or junction at the
//! name or in the directories above it.
//!
//! ## Owns
//! - The `clio-nofollow` VFS, a copy of the default Windows VFS whose `xOpen`
//!   runs under a held, link-free directory chain and entry
//! - The plan for each open request: refuse, pass on, or hold, and how the
//!   entry is opened
//! - The refusal of WAL files, whose `-shm` partner SQLite opens outside `xOpen`
//!
//! ## Does not own
//! - The database open, its path resolution and its error text
//!   (`sqlite_path`)
//! - The link rule for files Clio opens itself (`store_lock`,
//!   `local_kms_migrate`, `clio-config`'s `link_open`)
//!
//! ## Boundary
//!
//! Changes to how SQLite's own Windows opens are guarded should normally
//! require changes here. Changes to which path a store opens should not.
//!
//! Keep this module focused on the Windows SQLite open guard.
//!
//! # Why a VFS
//!
//! The default Windows VFS opens the `-journal`, `-wal` and super-journal
//! files with a plain `CreateFileW`, which follows a link or junction at the
//! name and in every directory above it. A check before SQLite's open would
//! leave a window in which the entry could be swapped. This VFS instead opens
//! each directory of the path and then the entry itself as the reparse point
//! it is, refuses a link or junction, and holds every handle while the wrapped
//! VFS opens the same name. The held handles share no delete access, so no
//! entry on the path can be renamed, removed or replaced until SQLite has its
//! own handle; the name SQLite opens is the entry that was judged.
//!
//! The `-shm` file is opened by the wrapped VFS directly, not through `xOpen`,
//! so it cannot be guarded here. Clio stores use rollback journals and never
//! WAL, so a WAL open is refused instead: no `-shm` file is ever opened, and a
//! `-wal` file planted next to a store cannot be read as committed pages.
//!
//! The plan is compiled on every host, so its flag rules are tested everywhere;
//! the VFS and its opens are Windows only.

use std::ffi::c_int;
use std::path::Path;

use rusqlite::ffi;

/// What the guarded open does with one SQLite open request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Plan {
    /// Refused: a WAL file, whose `-shm` partner cannot be guarded.
    Refuse,
    /// Passed on unchanged: a file with no name is a temporary file in
    /// SQLite's temporary directory, and a delete-on-close open needs delete
    /// access the held handles would refuse. Both are SQLite's scratch files.
    PassOn,
    /// Opened under the held directory chain and entry.
    Hold(EntryOpen),
}

/// How the held entry is opened, matching what SQLite asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum EntryOpen {
    /// Read only; the entry must exist.
    ReadOnly,
    /// Read-write; the entry must exist.
    ReadWrite,
    /// Read-write, created when missing.
    Create,
    /// Read-write, created and refused when anything is at the name.
    CreateNew,
}

/// The plan for an open request with SQLite's `flags`, for a named file or not.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn plan(flags: c_int, named: bool) -> Plan {
    if flags & ffi::SQLITE_OPEN_WAL != 0 {
        return Plan::Refuse;
    }
    if !named || flags & ffi::SQLITE_OPEN_DELETEONCLOSE != 0 {
        return Plan::PassOn;
    }
    Plan::Hold(if flags & ffi::SQLITE_OPEN_READWRITE == 0 {
        EntryOpen::ReadOnly
    } else if flags & ffi::SQLITE_OPEN_EXCLUSIVE != 0 {
        EntryOpen::CreateNew
    } else if flags & ffi::SQLITE_OPEN_CREATE != 0 {
        EntryOpen::Create
    } else {
        EntryOpen::ReadWrite
    })
}

/// The flags the wrapped VFS gets. A held entry that `CreateNew` made exists
/// by then, so the wrapped open must take the existing file and is not asked
/// for an exclusive create.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn passed_flags(flags: c_int, plan: Plan) -> c_int {
    match plan {
        Plan::Hold(_) => flags & !ffi::SQLITE_OPEN_EXCLUSIVE,
        Plan::Refuse | Plan::PassOn => flags,
    }
}

/// Every directory above `path`, from the root down, so each one is opened
/// inside one already held.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn directories(path: &Path) -> Vec<&Path> {
    let mut dirs: Vec<&Path> = path
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    dirs.reverse();
    dirs
}

#[cfg(windows)]
#[path = "sqlite_vfs_windows.rs"]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{VFS_NAME, ensure_registered};

#[cfg(test)]
#[path = "sqlite_vfs_tests.rs"]
mod tests;
