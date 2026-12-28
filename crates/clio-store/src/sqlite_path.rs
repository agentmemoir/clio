// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//! SQLite file-path helpers.

use crate::migrate::IntoAmError;
use clio_types::{AmError, ErrorCode};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// Refuse a database path that SQLite reads as a URI.
///
/// The bundled SQLite is built with `SQLITE_USE_URI`, so a name that starts
/// with `file:` opens whatever file the URI names, whatever the open flags say.
/// Clio's owner-only mode, store lock, key-store path and restore all use the
/// path as written, so they would guard a different file than the one SQLite
/// opened. A URI is therefore refused before anything is created.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the path starts with `file:`.
pub(crate) fn refuse_uri(path: &Path) -> Result<(), AmError> {
    let is_uri = path
        .as_os_str()
        .as_encoded_bytes()
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"file:"));
    if is_uri {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "the SQLite path `{}` is a `file:` URI. Clio opens a SQLite store by its \
                 file path only; give the path without `file:` and without URI parameters",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Create `dir` and any missing parents owner-only (0700 on Unix).
///
/// A directory that already exists keeps its mode, so a shared parent such as
/// a home directory is never changed.
///
/// # Errors
/// The directory cannot be created.
pub(crate) fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub(crate) fn create_parent_dir(parent: &Path) -> Result<(), AmError> {
    create_private_dir_all(parent).map_err(|e| {
        AmError::new(
            ErrorCode::Internal,
            format!("create sqlite parent dir `{}`: {e}", parent.display()),
        )
    })
}

pub(crate) fn ensure_parent(path: &Path) -> Result<(), AmError> {
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    create_parent_dir(parent)
}

/// Leave the database file owner-only, creating it when it is missing.
///
/// The mode is set in the `open` call that creates the file, so no window
/// exists in which the process umask's default mode is in place, and an
/// existing file that a previous build created more widely readable is
/// tightened too. Only the file is touched: the directory keeps its mode.
///
/// The open follows no link and waits on no FIFO, and the mode is set on the
/// descriptor it returned, so a link planted at the path cannot carry the
/// create or the mode change to another file.
///
/// # Errors
/// The file cannot be created or its permissions cannot be changed.
#[cfg(unix)]
pub(crate) fn ensure_owner_only(path: &Path) -> Result<(), AmError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(no_follow_flags())
        .open(path)
        .map_err(|e| {
            AmError::new(
                ErrorCode::Internal,
                format!("create sqlite file `{}` owner-only: {e}", path.display()),
            )
        })?;
    set_owner_only(&file, path)
}

/// Make an already-open file owner-only, through its descriptor.
///
/// # Errors
/// The descriptor is not a regular file, or its mode cannot be changed.
#[cfg(unix)]
pub(crate) fn set_owner_only(file: &std::fs::File, path: &Path) -> Result<(), AmError> {
    use std::os::unix::fs::PermissionsExt;
    let refused = |what: String| {
        AmError::new(
            ErrorCode::Internal,
            format!("make `{}` owner-only: {what}", path.display()),
        )
    };
    let meta = file.metadata().map_err(|e| refused(e.to_string()))?;
    if !meta.is_file() {
        return Err(refused("it is not a regular file".to_owned()));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| refused(e.to_string()))
}

/// Open options that never act through a link at the final name.
///
/// On Unix the open refuses a link (`O_NOFOLLOW`) and creates a missing file
/// owner-only. On Windows the open names a link or junction itself instead of
/// its target, and [`refuse_link`] must then judge the handle it returned.
pub(crate) fn no_follow_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    options
}

/// `path` with its parent directory resolved, so the only name that can still
/// be a link is the final one.
///
/// A connection opened by [`open_sqlite`] carries `SQLITE_OPEN_NOFOLLOW` on
/// Unix, and SQLite applies it to every file the connection names, so a
/// `VACUUM INTO` target is passed through here too. On Windows the
/// connection's VFS refuses a link or junction in any directory of a name it
/// opens, so a name SQLite opens must have its directories resolved first.
///
/// # Errors
/// The path names no file, or its parent cannot be resolved.
pub(crate) fn resolved_path(path: &Path) -> Result<std::path::PathBuf, AmError> {
    let refused = |what: String| {
        AmError::new(
            ErrorCode::Internal,
            format!("resolve `{}`: {what}", path.display()),
        )
    };
    let name = path
        .file_name()
        .ok_or_else(|| refused("the path names no file".to_owned()))?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = std::fs::canonicalize(parent.unwrap_or(Path::new(".")))
        .map_err(|e| refused(e.to_string()))?;
    Ok(dir.join(name))
}

/// Open the SQLite database at `path` so the link rule holds for the file
/// SQLite itself opens, not only for an earlier check of the path.
///
/// On Unix the parent directory is resolved once and SQLite opens the name in
/// it with `SQLITE_OPEN_NOFOLLOW`: SQLite then refuses a link at the final name,
/// and its own `open` passes `O_NOFOLLOW`, so a link swapped in after any
/// earlier check is refused by the open that would have used it.
///
/// On Windows the parent directory is resolved once too, the entry at the path
/// is opened first, a link or junction there is refused, and that handle is
/// held while SQLite opens the path. The held handle does not share delete
/// access, so the entry cannot be renamed or replaced until SQLite has its own
/// handle, which does not share it either. SQLite opens through the
/// `clio-nofollow` VFS, which holds every directory of the name and the entry
/// itself across each open, the database's and every sidecar's, and refuses a
/// link or junction in any of them.
///
/// The connection overwrites the bytes it frees. A `DELETE` or an `UPDATE` only
/// unlinks the old content, and SQLite leaves it in the freed space of the file,
/// where a copy of the database, a backup, or a volume snapshot still holds it.
///
/// # Errors
/// The path is a link, the parent cannot be resolved, or SQLite cannot open it.
pub(crate) fn open_sqlite(path: &Path, flags: OpenFlags) -> Result<Connection, AmError> {
    let conn = open_no_follow(path, flags)?;
    conn.execute_batch("PRAGMA secure_delete = ON")
        .am("enable secure_delete")?;
    Ok(conn)
}

/// The open of [`open_sqlite`], with the link rule alone.
fn open_no_follow(path: &Path, flags: OpenFlags) -> Result<Connection, AmError> {
    let refused = |what: String| {
        AmError::new(
            ErrorCode::Internal,
            format!("open sqlite file `{}`: {what}", path.display()),
        )
    };
    #[cfg(unix)]
    {
        Connection::open_with_flags(
            resolved_path(path)?,
            flags | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|e| refused(e.to_string()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        crate::sqlite_vfs::ensure_registered()?;
        let path = &resolved_path(path)?;
        let held = no_follow_options()
            .read(true)
            .share_mode(FILE_SHARE_READ_WRITE)
            .open(path)
            .map_err(|e| refused(e.to_string()))?;
        refuse_link(&held, path)?;
        let conn = Connection::open_with_flags_and_vfs(path, flags, crate::sqlite_vfs::VFS_NAME)
            .map_err(|e| refused(e.to_string()));
        drop(held);
        conn
    }
    #[cfg(not(any(unix, windows)))]
    {
        Connection::open_with_flags(path, flags).map_err(|e| refused(e.to_string()))
    }
}

/// `O_NOFOLLOW | O_NONBLOCK`: a link at the final name is refused, and a FIFO
/// does not block the open.
#[cfg(unix)]
pub(crate) fn no_follow_flags() -> i32 {
    use rustix::fs::OFlags;
    (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32
}

/// Create the database file when it is missing, and refuse a link at the path.
///
/// Windows has no Unix mode to set, so this keeps the link rule only. The open
/// names a reparse point itself instead of what it points at, and the handle it
/// returned is then judged, so a symbolic link or junction planted at the path
/// is refused and nothing is created or opened through it.
///
/// # Errors
/// The path is a link or junction or not a regular file, or the file cannot be
/// created.
#[cfg(windows)]
pub(crate) fn ensure_owner_only(path: &Path) -> Result<(), AmError> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| {
            AmError::new(
                ErrorCode::Internal,
                format!("create sqlite file `{}`: {e}", path.display()),
            )
        })?;
    refuse_link(&file, path)
}

/// `FILE_FLAG_OPEN_REPARSE_POINT`: the open names a symbolic link or junction
/// itself, not its target.
#[cfg(windows)]
pub(crate) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// `FILE_FLAG_BACKUP_SEMANTICS`: lets the open name a directory junction,
/// which otherwise fails as access denied before [`refuse_link`] can judge it.
#[cfg(windows)]
pub(crate) const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// Refuse an opened file that is a link or junction, or not a regular file.
///
/// The file must have been opened with [`FILE_FLAG_OPEN_REPARSE_POINT`], so the
/// handle describes the entry at the path and not a link's target. Other
/// reparse points (a cloud placeholder, a deduplicated file) are ordinary files.
///
/// # Errors
/// The handle is a link or junction or not a regular file, or it cannot be read.
#[cfg(windows)]
pub(crate) fn refuse_link(file: &std::fs::File, path: &Path) -> Result<(), AmError> {
    let refused = |what: String| {
        AmError::new(
            ErrorCode::Internal,
            format!("open `{}`: {what}", path.display()),
        )
    };
    let meta = file.metadata().map_err(|e| refused(e.to_string()))?;
    // `is_symlink` is true for name-surrogate tags only: links and junctions.
    if meta.file_type().is_symlink() {
        return Err(refused(
            "refused because it is a link or junction; replace it with a regular file".to_owned(),
        ));
    }
    if !meta.is_file() {
        return Err(refused("it is not a regular file".to_owned()));
    }
    Ok(())
}

/// Permissions are already process-scoped on hosts that are neither Unix nor
/// Windows.
///
/// # Errors
/// Never.
#[cfg(not(any(unix, windows)))]
pub(crate) fn ensure_owner_only(_path: &Path) -> Result<(), AmError> {
    Ok(())
}

#[cfg(test)]
#[path = "sqlite_path_tests.rs"]
mod tests;
