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

use clio_types::{AmError, ErrorCode};
use rusqlite::ffi;
use std::ffi::{CStr, c_int};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

/// The name the guarded VFS is registered under.
pub(crate) const VFS_NAME: &str = "clio-nofollow";

const VFS_NAME_C: &CStr = c"clio-nofollow";

/// `FILE_SHARE_READ | FILE_SHARE_WRITE`: no `FILE_SHARE_DELETE`, so a held
/// entry cannot be renamed or removed, while SQLite can still read and write it.
const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;

/// `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`: the open names a
/// link or junction itself, and a directory can be opened.
const OPEN_AS_ENTRY: u32 = crate::sqlite_path::FILE_FLAG_OPEN_REPARSE_POINT
    | crate::sqlite_path::FILE_FLAG_BACKUP_SEMANTICS;

/// The default VFS this one wraps, stored once before this VFS is registered.
static INNER: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(std::ptr::null_mut());

static REGISTER: OnceLock<Result<(), String>> = OnceLock::new();

/// Register the guarded VFS once per process. It is not made the default.
///
/// # Errors
/// SQLite has no default VFS or refuses the registration.
pub(crate) fn ensure_registered() -> Result<(), AmError> {
    REGISTER.get_or_init(register).clone().map_err(|why| {
        AmError::new(
            ErrorCode::Internal,
            format!("register the {VFS_NAME} VFS: {why}"),
        )
    })
}

#[allow(unsafe_code)]
fn register() -> Result<(), String> {
    // SAFETY: a null name asks SQLite for its default VFS. The call takes no
    // other argument and initializes SQLite itself when needed.
    let inner = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
    if inner.is_null() {
        return Err("SQLite has no default VFS".to_owned());
    }
    // SAFETY: `inner` is non-null and points to a registered VFS, which SQLite
    // never frees. `sqlite3_vfs` is a plain `Copy` struct of integers and
    // pointers, so reading it copies the wrapped VFS's settings and methods.
    let mut shim = unsafe { *inner };
    if shim.xOpen.is_none() {
        return Err("the default VFS has no open method".to_owned());
    }
    INNER.store(inner, Ordering::Release);
    shim.pNext = std::ptr::null_mut();
    shim.zName = VFS_NAME_C.as_ptr();
    shim.xOpen = Some(open_guarded);
    // Every other method and setting stays the wrapped VFS's: they read only
    // fields this copy shares with it, so they work with either pointer.
    let shim: &'static mut ffi::sqlite3_vfs = Box::leak(Box::new(shim));
    // SAFETY: `shim` is leaked, so it lives for the rest of the process as SQLite
    // requires of a registered VFS; its name is a static C string; the
    // `OnceLock` registers it once; `0` keeps the default VFS unchanged.
    let rc = unsafe { ffi::sqlite3_vfs_register(shim, 0) };
    if rc == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(format!("sqlite3_vfs_register returned {rc}"))
    }
}

/// The guarded `xOpen`: hold the path's directories and entry, refusing a link
/// or junction, then let the wrapped VFS open the name while they are held.
#[allow(unsafe_code)]
unsafe extern "C" fn open_guarded(
    _vfs: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    let inner = INNER.load(Ordering::Acquire);
    if inner.is_null() || flags & ffi::SQLITE_OPEN_WAL != 0 {
        return ffi::SQLITE_CANTOPEN;
    }
    // SAFETY: `inner` is the non-null default VFS stored before this VFS was
    // registered, and SQLite never frees a registered VFS.
    let Some(open) = (unsafe { (*inner).xOpen }) else {
        return ffi::SQLITE_CANTOPEN;
    };
    // A file with no name is a temporary file in SQLite's temporary directory,
    // and a delete-on-close open needs delete access the held handles would
    // refuse; both are SQLite's own scratch files and are passed on unchanged.
    let mut flags = flags;
    let held = if name.is_null() || flags & ffi::SQLITE_OPEN_DELETEONCLOSE != 0 {
        Vec::new()
    } else {
        // SAFETY: SQLite passes a NUL-terminated UTF-8 name that stays valid for
        // the whole call.
        let name = unsafe { CStr::from_ptr(name) };
        match std::panic::catch_unwind(|| hold(name, flags)) {
            Ok(Ok(held)) => held,
            _ => return ffi::SQLITE_CANTOPEN,
        }
    };
    if !held.is_empty() {
        // The held entry was created by `create_new` when SQLite asked for an
        // exclusive create, so the wrapped open must take the existing file.
        flags &= !ffi::SQLITE_OPEN_EXCLUSIVE;
    }
    // SAFETY: the arguments are SQLite's own and are passed on unchanged, with
    // the wrapped VFS as its own `pVfs`, as a shim must call the VFS it wraps.
    let rc = unsafe { open(inner, name, file, flags, out_flags) };
    // SQLite's own handle shares no delete access either, so the entry stays
    // the judged one after these handles close.
    drop(held);
    rc
}

/// Open every directory above `name` and then the entry itself as the reparse
/// point it is, refuse a link or junction, and return the held handles.
///
/// # Errors
/// The name is not UTF-8, a directory or the entry is a link or junction or
/// of the wrong kind, or an open fails.
pub(crate) fn hold(name: &CStr, flags: c_int) -> io::Result<Vec<File>> {
    let path = Path::new(
        name.to_str()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the name is not UTF-8"))?,
    );
    let dirs: Vec<&Path> = path
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    let mut held = Vec::with_capacity(dirs.len() + 1);
    // From the root down, so each directory is opened inside one already held.
    for dir in dirs.into_iter().rev() {
        held.push(open_entry(OpenOptions::new().read(true), dir, Kind::Dir)?);
    }
    held.push(open_file(path, flags)?);
    Ok(held)
}

/// Open the entry as SQLite asked: read-write with its create mode, or read
/// only. A read-only file that refuses write access is held read-only, so
/// SQLite's own fallback to a read-only open still works.
fn open_file(path: &Path, flags: c_int) -> io::Result<File> {
    if flags & ffi::SQLITE_OPEN_READWRITE == 0 {
        return open_entry(OpenOptions::new().read(true), path, Kind::File);
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if flags & ffi::SQLITE_OPEN_EXCLUSIVE != 0 {
        options.create_new(true);
    } else if flags & ffi::SQLITE_OPEN_CREATE != 0 {
        options.create(true);
    }
    match open_entry(&mut options, path, Kind::File) {
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                && flags & ffi::SQLITE_OPEN_EXCLUSIVE == 0 =>
        {
            open_entry(OpenOptions::new().read(true), path, Kind::File)
        }
        other => other,
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Dir,
    File,
}

/// Open `path` as the entry it is, sharing no delete access, and refuse a link
/// or junction or an entry of the wrong kind.
fn open_entry(options: &mut OpenOptions, path: &Path, kind: Kind) -> io::Result<File> {
    let file = options
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(OPEN_AS_ENTRY)
        .open(path)?;
    let meta = file.metadata()?;
    // `is_symlink` is true for name-surrogate tags only: links, junctions and
    // mount points. Other reparse points, such as a cloud placeholder, are
    // ordinary entries.
    if meta.file_type().is_symlink() {
        return Err(io::Error::other(format!(
            "`{}` is a link or junction",
            path.display()
        )));
    }
    let right_kind = match kind {
        Kind::Dir => meta.is_dir(),
        Kind::File => meta.is_file(),
    };
    if !right_kind {
        return Err(io::Error::other(format!(
            "`{}` is not a regular {}",
            path.display(),
            match kind {
                Kind::Dir => "directory",
                Kind::File => "file",
            }
        )));
    }
    Ok(file)
}

#[cfg(test)]
#[path = "sqlite_vfs_windows_tests.rs"]
mod tests;
