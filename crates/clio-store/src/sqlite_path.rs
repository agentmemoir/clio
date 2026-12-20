// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//! SQLite file-path helpers.

use clio_types::{AmError, ErrorCode};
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
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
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
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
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
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ensure_parent_noop_for_bare_filename() {
        assert!(ensure_parent(Path::new("bare.db")).is_ok());
    }

    #[test]
    fn create_parent_dir_errors_when_path_is_a_file() {
        let base = std::env::temp_dir().join(format!("am-file-{}", std::process::id()));
        std::fs::write(&base, b"x").unwrap();
        let err = create_parent_dir(&base).unwrap_err();
        assert!(err.message.contains(&base.display().to_string()));
        let _ = std::fs::remove_file(&base);
    }

    /// The file's permission bits, on a host that has them.
    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("stat the database file")
            .permissions()
            .mode()
            & 0o777
    }

    /// A scratch directory removed when the guard drops.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(tag: &str) -> Scratch {
        Scratch(crate::test_unique::scratch_dir(&format!(
            "clio-store-owner-only-{tag}"
        )))
    }

    #[cfg(unix)]
    #[test]
    fn ensure_owner_only_creates_a_missing_file_at_0600() {
        let dir = scratch("missing");
        let path = dir.0.join("clio.db");
        ensure_owner_only(&path).expect("leave a missing file owner-only");
        assert!(path.exists(), "the missing file must be created");
        assert_eq!(mode_of(&path), 0o600, "a created file must be owner-only");
    }

    /// Regression for #916: the database path was opened and its mode changed
    /// through a link, so a link at the path moved both to another file.
    #[cfg(unix)]
    #[test]
    fn ensure_owner_only_refuses_a_link_and_leaves_its_target_alone() {
        let dir = scratch("link");
        let victim = dir.0.join("victim");
        std::fs::write(&victim, b"keep").expect("write the victim");
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644))
            .expect("victim mode");
        let path = dir.0.join("clio.db");
        std::os::unix::fs::symlink(&victim, &path).expect("plant the link");
        assert!(ensure_owner_only(&path).is_err(), "a link is refused");
        assert_eq!(mode_of(&victim), 0o644, "the target's mode is unchanged");
        assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");
    }

    /// Regression for #980: on Windows the database path was opened through a
    /// link, so a link at the path moved the create and the open to its target.
    #[cfg(windows)]
    #[test]
    fn ensure_owner_only_refuses_a_reparse_point_and_leaves_its_target_alone() {
        let dir = scratch("reparse");
        let victim = dir.0.join("victim");
        std::fs::write(&victim, b"keep").expect("write the victim");
        let path = dir.0.join("clio.db");
        std::os::windows::fs::symlink_file(&victim, &path).expect("plant the link");
        assert!(ensure_owner_only(&path).is_err(), "a link is refused");
        assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");

        // A dangling link is refused too, and nothing is created at its target.
        let absent = dir.0.join("absent");
        let dangling = dir.0.join("dangling.db");
        std::os::windows::fs::symlink_file(&absent, &dangling).expect("plant the link");
        assert!(
            ensure_owner_only(&dangling).is_err(),
            "a dangling link is refused"
        );
        assert!(!absent.exists(), "nothing is created through the link");
    }

    /// Regression for #916: a new store directory took the umask's 0755.
    #[cfg(unix)]
    #[test]
    fn a_new_parent_directory_is_owner_only() {
        // A restrictive umask would give 0700 without the explicit mode, so the
        // assertion runs in a child process with a known umask.
        const CHILD: &str = "CLIO_TEST_UMASK_SET";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new("sh")
                .args(["-c", "umask 022 && exec \"$0\" \"$@\""])
                .arg(std::env::current_exe().expect("this test binary"))
                .args([
                    "--exact",
                    "sqlite_path::tests::a_new_parent_directory_is_owner_only",
                ])
                .env(CHILD, "1")
                .status()
                .expect("run the child");
            assert!(status.success(), "the check under umask 022 failed");
            return;
        }
        let dir = scratch("parent");
        let parent = dir.0.join("data").join("clio");
        ensure_parent(&parent.join("clio.db")).expect("create the parent");
        assert_eq!(mode_of(&parent), 0o700);
        assert_eq!(mode_of(&dir.0.join("data")), 0o700);
    }

    /// Regression for #912: SQLite reads a `file:` name as a URI and opens a
    /// different file than the one the lock, the mode and the key store guard.
    #[test]
    fn a_file_uri_is_refused() {
        for path in ["file:/tmp/clio.db", "FILE:clio.db", "file:clio.db?mode=rwc"] {
            let err = refuse_uri(Path::new(path)).expect_err(path);
            assert_eq!(err.code, ErrorCode::InvalidArgument, "{path}");
        }
        for path in ["/tmp/clio.db", "clio.db", "./file:clio.db", "files/clio.db"] {
            assert!(refuse_uri(Path::new(path)).is_ok(), "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_owner_only_tightens_an_existing_world_readable_file() {
        let dir = scratch("tighten");
        let path = dir.0.join("clio.db");
        std::fs::write(&path, b"").expect("write the database file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("make the file world-readable");
        ensure_owner_only(&path).expect("tighten the existing file");
        assert_eq!(mode_of(&path), 0o600, "an existing file must be tightened");
    }
}
