// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for holding a skill package directory open and
//! doing every install write relative to it, so the directory the link check
//! judged is the directory the assets are written into.
//!
//! ## Owns
//! - `PackageDir`, the held package directory, and the walk that opens it
//! - The per-file temp create, the rename over the target, and the marker read
//!
//! ## Does not own
//! - What is written, in what order, or when a root is left alone (`skill_install`)
//! - The temp name shape the package scan recognises (`skill_install_plan`)
//!
//! ## Boundary
//!
//! A path that is checked and then written through resolves its components
//! twice, so a component swapped for a link in between sends the write to
//! another directory. Here every component below the home directory is opened
//! once, without following a link, relative to the one before it, and every
//! later step names a bare file in the held directory.
//!
//! Keep this module focused on the held package directory.

use crate::agent_harness_write::WriteError;
use crate::skill_install_plan::temp_sibling_name;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, mkdirat, open, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// One directory of a skill package, held open. `shown` is its path for messages.
pub(crate) struct PackageDir {
    fd: OwnedFd,
    shown: PathBuf,
}

impl PackageDir {
    /// Open `package`, creating what is missing. `home` is opened as it is,
    /// so a home that is itself a link is not a refusal; every component below
    /// it is opened without following a link, relative to the one before it.
    /// A package outside `home` is walked from the root.
    ///
    /// # Errors
    /// A component is a link or not a directory, or cannot be created or opened.
    pub(crate) fn open(home: Option<&Path>, package: &Path) -> Result<Self, WriteError> {
        let (start, relative) = match home.and_then(|home| {
            package
                .strip_prefix(home)
                .ok()
                .map(|relative| (home, relative))
        }) {
            Some(split) => split,
            None => (Path::new("/"), package),
        };
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let mut dir = Self {
            fd: open(start, flags, Mode::empty()).map_err(|err| errno_error("open", start, err))?,
            shown: start.to_path_buf(),
        };
        for component in relative.components() {
            match component {
                Component::Normal(name) => dir = dir.subdir(name)?,
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(WriteError::Io {
                        detail: format!("refusing to install into {}", package.display()),
                    });
                }
            }
        }
        Ok(dir)
    }

    /// Open the directory `name` inside this one without following a link,
    /// creating it first when it is missing.
    ///
    /// # Errors
    /// `name` is a link or not a directory, or cannot be created or opened.
    pub(crate) fn subdir(&self, name: &OsStr) -> Result<Self, WriteError> {
        let shown = self.shown.join(name);
        if let Err(err) = mkdirat(&self.fd, name, Mode::from(0o777))
            && err != Errno::EXIST
        {
            return Err(errno_error("create", &shown, err));
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(&self.fd, name, flags, Mode::empty()).map_err(|err| {
            // `O_NOFOLLOW` reports a link as `ELOOP`; with `O_DIRECTORY` some
            // systems report `ENOTDIR` first, so that case asks what the entry is.
            let link = err == Errno::LOOP
                || (err == Errno::NOTDIR
                    && statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                        FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
                    }));
            if link {
                WriteError::Io {
                    detail: format!(
                        "refusing to install through the symbolic link {}",
                        shown.display()
                    ),
                }
            } else {
                errno_error("create", &shown, err)
            }
        })?;
        Ok(Self { fd, shown })
    }

    /// The bytes of the file `name` in this directory, or `None` when it is
    /// missing, is a link, or cannot be read.
    pub(crate) fn read(&self, name: &str) -> Option<Vec<u8>> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = openat(&self.fd, name, flags, Mode::empty()).ok()?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    /// Write the package-relative `path` (`references/x.md`), opening or
    /// creating each directory on the way inside this one.
    ///
    /// # Errors
    /// As [`Self::subdir`] and [`Self::write_atomic`].
    pub(crate) fn write_nested(&self, path: &str, bytes: &[u8]) -> Result<(), WriteError> {
        match path.split_once('/') {
            Some((dir, rest)) => self.subdir(OsStr::new(dir))?.write_nested(rest, bytes),
            None => self.write_atomic(path, bytes),
        }
    }

    /// Replace `name` in this directory with `bytes`, through a new temp
    /// sibling and a rename. The temp is created exclusively and without
    /// following a link, and both names are bare names in the held directory.
    ///
    /// # Errors
    /// The temp cannot be created or written, or the rename fails.
    pub(crate) fn write_atomic(&self, name: &str, bytes: &[u8]) -> Result<(), WriteError> {
        let tmp = temp_name(name);
        let shown_tmp = self.shown.join(&tmp);
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(&self.fd, tmp.as_str(), flags, Mode::from(0o666))
            .map_err(|err| errno_error("write", &shown_tmp, err))?;
        let written = std::fs::File::from(fd).write_all(bytes);
        if let Err(error) = written {
            let _ = unlinkat(&self.fd, tmp.as_str(), AtFlags::empty());
            return Err(WriteError::Io {
                detail: format!("failed to write {}: {error}", shown_tmp.display()),
            });
        }
        if let Err(err) = renameat(&self.fd, tmp.as_str(), &self.fd, name) {
            let _ = unlinkat(&self.fd, tmp.as_str(), AtFlags::empty());
            return Err(errno_error("replace", &self.shown.join(name), err));
        }
        Ok(())
    }
}

/// A hidden temp sibling name for `name`, unique across threads and processes.
fn temp_name(name: &str) -> String {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    temp_sibling_name(name, std::process::id(), nanos, seq)
}

fn errno_error(action: &str, path: &Path, err: Errno) -> WriteError {
    WriteError::Io {
        detail: format!(
            "failed to {action} {}: {}",
            path.display(),
            std::io::Error::from(err)
        ),
    }
}

#[cfg(test)]
#[path = "skill_install_dir_tests.rs"]
mod tests;
