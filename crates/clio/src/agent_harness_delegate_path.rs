// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for listing the `PATH` candidates for a harness
//! binary and holding the exact file that was inspected until the vendor
//! command starts from it.
//!
//! ## Owns
//! - `path_candidates`: the `PATH` entries joined with the binary name, in
//!   search order, with no filesystem check
//! - `Held`: the opened file, or the canonical executable path on a platform
//!   that cannot start a program from a descriptor
//! - `dir_is_safe` and `file_is_safe`: the ownership and write-bit tests the
//!   no-descriptor platform applies to the target and its parent directories
//!
//! ## Does not own
//! - The vendor argument list, its stdin, output capture, and the retry on a
//!   busy executable (see `agent_harness_delegate`)
//! - The harness registry, or which harness is installed (see `agent_harness`)
//! - Reading or writing the harness config file
//!
//! ## Boundary
//!
//! Changes to how a harness binary is located, judged, or held for exec should
//! normally require changes here. Changes to how the vendor command is built,
//! or to what its outcome means, should not.
//!
//! Keep this module focused on the binary between the lookup and the spawn.

#[cfg(unix)]
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The `PATH` candidates for `binary`, in search order. No filesystem check:
/// a candidate is judged only when it is opened.
pub(crate) fn path_candidates(binary: &str) -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|value| path_candidates_from(&value, binary))
        .unwrap_or_default()
}

/// [`path_candidates`] for an injected `PATH` value, so a test can name the
/// entries without changing the process environment.
fn path_candidates_from(value: &OsStr, binary: &str) -> Vec<PathBuf> {
    std::env::split_paths(value)
        .map(|dir| dir.join(binary))
        .collect()
}

/// The harness binary, opened once and named by that descriptor at every spawn.
///
/// Requires procfs at `/proc/self/fd`: that is the only name the kernel can
/// start a held descriptor by.
#[cfg(target_os = "linux")]
pub(crate) struct Held {
    file: std::fs::File,
    path: PathBuf,
}

#[cfg(target_os = "linux")]
impl Held {
    /// Open `path` and keep the descriptor. The descriptor is the object
    /// `fstat` judges here and the object the kernel starts, so a name replaced
    /// after this call cannot change what runs.
    ///
    /// `O_PATH` alone: refusing a symbolic link would break package-manager
    /// installs, and close-on-exec would stop a `#!` interpreter from reopening
    /// the descriptor path after the kernel hands it the script.
    ///
    /// # Errors
    /// `path` cannot be opened, or the opened file is not a regular file or has
    /// no exec bit.
    pub(crate) fn open(path: &Path) -> std::io::Result<Held> {
        use rustix::fs::{Mode, OFlags};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let fd =
            rustix::fs::open(path, OFlags::PATH, Mode::empty()).map_err(std::io::Error::from)?;
        let file = std::fs::File::from(fd);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
        // The ownership and write-bit tests the platform without a descriptor
        // applies, so a binary another user can rewrite is refused here too.
        let euid = rustix::process::geteuid().as_raw();
        if !file_is_safe(metadata.uid(), metadata.permissions().mode(), euid) {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
        chain_is_safe(path)?;
        Ok(Held {
            file,
            path: path.to_path_buf(),
        })
    }

    /// The candidate path this file was opened from.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A command that starts the held file, with its stored path as `argv0`.
    pub(crate) fn command(&self) -> Command {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()));
        command.arg0(self.path());
        command
    }
}

/// Walk `path` as the kernel resolves it and judge every directory that holds
/// an entry on the way, including each directory that holds a symbolic link. A
/// directory another user can write to could retarget what runs.
///
/// # Errors
/// A directory or link fails the ownership and write-bit test, a part of the
/// path cannot be read, or there are too many links.
#[cfg(unix)]
fn chain_is_safe(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Component;

    let euid = rustix::process::geteuid().as_raw();
    let refused = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let parts = |path: &Path| {
        path.components()
            .map(|part| part.as_os_str().to_owned())
            .collect::<Vec<_>>()
    };
    let mut pending = VecDeque::from(parts(&std::path::absolute(path)?));
    let mut dir = PathBuf::from("/");
    let mut links = 0;
    while let Some(part) = pending.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::RootDir) => dir = PathBuf::from("/"),
            Some(Component::ParentDir) => {
                dir.pop();
            }
            Some(Component::Normal(_)) => {
                let meta = std::fs::metadata(&dir)?;
                let mode = meta.permissions().mode();
                if !meta.is_dir() || !dir_is_safe(meta.uid(), mode, euid) {
                    return Err(refused());
                }
                let entry = dir.join(&part);
                let entry_meta = std::fs::symlink_metadata(&entry)?;
                if !entry_meta.file_type().is_symlink() {
                    dir = entry;
                    continue;
                }
                links += 1;
                if links > 40 || !link_is_safe(mode, entry_meta.uid(), euid) {
                    return Err(refused());
                }
                for part in parts(&std::fs::read_link(&entry)?).into_iter().rev() {
                    pending.push_front(part);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether a link owned by `uid` can be followed from a directory with
/// `dir_mode`. Any user can create an entry in a sticky directory such as
/// /tmp, so there only the caller's and root's links count.
#[cfg(unix)]
fn link_is_safe(dir_mode: u32, uid: u32, euid: u32) -> bool {
    dir_mode & 0o1000 == 0 || uid == 0 || uid == euid
}

/// The harness binary where no descriptor can be started: its canonical path,
/// held only after that file and every directory above it is judged safe from
/// another user's replacement.
///
/// Group write is accepted on a directory the caller owns, as Homebrew makes
/// its managed directories. A member of such a group can still replace the
/// binary. ACLs are out of scope.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) struct Held {
    path: PathBuf,
    exec_path: PathBuf,
}

#[cfg(all(unix, not(target_os = "linux")))]
impl Held {
    /// Canonicalize `path`, judge the canonical file, then judge every directory
    /// on the way to it. A directory another user can write to, or another
    /// user's file, could swap the executable after this call, so it is
    /// refused.
    ///
    /// # Errors
    /// `path` cannot be resolved, the target is not a regular file or has no
    /// exec bit or may be rewritten by another user, or a directory above it
    /// fails the ownership and write-bit test.
    pub(crate) fn open(path: &Path) -> std::io::Result<Held> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let exec_path = std::fs::canonicalize(path)?;
        let metadata = std::fs::metadata(&exec_path)?;
        let euid = rustix::process::geteuid().as_raw();
        let mode = metadata.permissions().mode();
        if !metadata.is_file() || mode & 0o111 == 0 || !file_is_safe(metadata.uid(), mode, euid) {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
        chain_is_safe(path)?;
        Ok(Held {
            path: path.to_path_buf(),
            exec_path,
        })
    }

    /// The candidate path this file was opened from.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A command that starts the canonical path, with the candidate path as
    /// `argv0`.
    pub(crate) fn command(&self) -> Command {
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(&self.exec_path);
        command.arg0(self.path());
        command
    }
}

/// Whether a directory owned by `uid` with `mode` keeps another user from
/// replacing its entries, given the effective user id `euid`. The caller may
/// own it, or root may own it with no group write; other write is never safe.
#[cfg(unix)]
fn dir_is_safe(uid: u32, mode: u32, euid: u32) -> bool {
    // A sticky directory owned by root, such as /tmp, keeps each user from renaming
    // or removing entries it does not own, so its group and other write bits are fine.
    let sticky_root = uid == 0 && (mode & 0o1000) != 0;
    let group_ok = (mode & 0o020) == 0 || sticky_root;
    let other_ok = (mode & 0o002) == 0 || sticky_root;
    (uid == euid || (uid == 0 && group_ok)) && other_ok
}

/// Whether a file owned by `uid` with `mode` keeps another user from rewriting
/// it, given the effective user id `euid`. Root or the caller must own it, and
/// group and other write must be clear.
#[cfg(unix)]
fn file_is_safe(uid: u32, mode: u32, euid: u32) -> bool {
    (uid == 0 || uid == euid) && (mode & 0o022) == 0
}

/// The harness binary where no descriptor exists: the looked-up path itself.
#[cfg(not(unix))]
pub(crate) struct Held {
    path: PathBuf,
}

#[cfg(not(unix))]
impl Held {
    /// Keep `path` for the spawn; this platform has no descriptor to hold.
    ///
    /// # Errors
    /// Never; the path was already looked up.
    pub(crate) fn open(path: &Path) -> std::io::Result<Held> {
        Ok(Held {
            path: path.to_path_buf(),
        })
    }

    /// The candidate path this file was opened from.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A command that starts the held path, as the earlier path-based spawn
    /// did.
    pub(crate) fn command(&self) -> Command {
        Command::new(self.path())
    }
}

#[cfg(test)]
#[path = "agent_harness_delegate_path_tests.rs"]
mod path_tests;
