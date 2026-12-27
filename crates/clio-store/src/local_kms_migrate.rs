// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for installing the local dev-KMS key-store file:
//! atomic creation, temp-file naming, owner-only permissions, and
//! parent-directory creation.
//!
//! ## Owns
//! - Atomic empty-store installation (hard link, or a rename that never replaces)
//! - Temp file names, permissions, and parent directories
//!
//! ## Does not own
//! - The SQLite schema and row operations (see `local_kms_db`)
//! - The v2 stored value shape (see `kms_migrate`)
//! - The DEK provider and its crypto (see `dek`)
//!
//! ## Boundary
//!
//! Changes to how a store is created should normally require changes here.
//! Changes to the stored value shape should require changes in `kms_migrate`
//! and not here. Changes to the SQLite schema or DEK lifecycle should not
//! require changes here.
//!
//! Keep this module focused on store installation.
//!
//! ## Concurrency
//!
//! An empty store is installed with a hard link, or with a rename that keeps an
//! existing file, so two processes creating it at once never replace each
//! other's open file.

use crate::local_kms_db::{init_schema, seed_format_version};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Distinguishes temp files created by concurrent threads in one process.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Install a fully initialized empty store at `path`.
///
/// The store takes its name only when `path` is still absent, so concurrent
/// creators keep one file instead of replacing each other's open store.
///
/// # Errors
/// The store cannot be built, linked, or renamed into place.
pub(crate) fn install_empty_store(path: &Path) -> Result<(), AmError> {
    crate::sqlite_path::refuse_uri(path)?;
    let tmp = create_temp(path)?;
    let built = (|| {
        let conn = crate::sqlite_path::open_sqlite(&tmp, rusqlite::OpenFlags::default())?;
        init_schema(&conn)?;
        seed_format_version(&conn)
    })();
    let built = built.and_then(|()| tighten_permissions(&tmp));
    if let Err(error) = built {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    let installed = place_store(&tmp, path, |from, to| std::fs::hard_link(from, to));
    let _ = std::fs::remove_file(&tmp);
    installed
}

/// Give the built store the name `path` through `link`, or through a rename
/// that never replaces where the filesystem has no hard links.
fn place_store(
    tmp: &Path,
    path: &Path,
    link: fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), AmError> {
    let placed = match link(tmp, path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            clio_config::rename_new(tmp, path)
        }
        linked => linked,
    };
    match placed {
        // Another process installed the store first; keep theirs.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        placed => placed.am("install key store"),
    }
}

/// Per-process, per-call temp name beside the store, so concurrent creators
/// never share a temp file and the install stays on one filesystem.
pub(crate) fn temp_path(path: &Path, kind: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!(".{}.{seq}.{kind}", std::process::id()));
    path.with_file_name(name)
}

/// Create the temp file exclusively and owner-only, so a link planted at its
/// name is never followed by SQLite. A taken name is left in place and the next
/// one is tried.
fn create_temp(path: &Path) -> Result<PathBuf, AmError> {
    loop {
        let tmp = temp_path(path, "create");
        match create_new_owner_only(&tmp) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            created => return created.map(|()| tmp).am("create key store"),
        }
    }
}

/// Create an empty file that did not exist, owner-only, without following a
/// link at its name.
fn create_new_owner_only(path: &Path) -> std::io::Result<()> {
    crate::sqlite_path::no_follow_options()
        .write(true)
        .create_new(true)
        .open(path)
        .map(drop)
}

/// Create the store's parent directory owner-only when it is missing.
///
/// # Errors
/// The directory cannot be created.
pub(crate) fn create_parent_dir(path: &Path) -> Result<(), AmError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        crate::sqlite_path::create_private_dir_all(parent).am("create key-store directory")?;
    }
    Ok(())
}

/// Tighten the store to owner-only permissions on Unix.
///
/// The file is opened without following a link and its mode is set through the
/// descriptor, so a link at the path cannot move the change to another file.
///
/// # Errors
/// The path is a link or not a regular file, or the permissions cannot be
/// changed.
#[cfg(unix)]
pub(crate) fn tighten_permissions(path: &Path) -> Result<(), AmError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(crate::sqlite_path::no_follow_flags())
        .open(path)
        .am("set key-store permissions")?;
    crate::sqlite_path::set_owner_only(&file, path)
}

/// Refuse a link at the store path on Windows.
///
/// Windows has no Unix mode to set. The file is opened as the entry at the path,
/// not a link's target, and the handle is judged, so a symbolic link or junction
/// standing there when the check runs is refused.
///
/// # Errors
/// The path is a link or junction or not a regular file, or it cannot be opened.
#[cfg(windows)]
pub(crate) fn tighten_permissions(path: &Path) -> Result<(), AmError> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(
            crate::sqlite_path::FILE_FLAG_OPEN_REPARSE_POINT
                | crate::sqlite_path::FILE_FLAG_BACKUP_SEMANTICS,
        )
        .open(path)
        .am("open key store")?;
    crate::sqlite_path::refuse_link(&file, path)
}

/// Permissions are already process-scoped on hosts that are neither Unix nor
/// Windows.
///
/// # Errors
/// Never.
#[cfg(not(any(unix, windows)))]
pub(crate) fn tighten_permissions(_path: &Path) -> Result<(), AmError> {
    Ok(())
}

#[cfg(test)]
#[path = "local_kms_migrate_tests.rs"]
mod tests;
