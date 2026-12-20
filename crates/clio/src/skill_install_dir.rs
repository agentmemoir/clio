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
//! - The reads, listing, and removals uninstall and the install plan make
//!   relative to the held directory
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
//! later step names a bare file in the held directory. A package outside the
//! home is walked from the root, and the one link that walk crosses is a system
//! link that only root can make or change (`/tmp` on macOS): its target is read
//! through the held directory and walked the same way.
//!
//! Keep this module focused on the held package directory.

use crate::agent_harness_write::WriteError;
use crate::skill_install_plan::temp_sibling_name;
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use skill_install_dir_links::{MAX_SYSTEM_LINKS, Step};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What a read of one file in a held directory found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileRead {
    /// The file's bytes.
    Bytes(Vec<u8>),
    /// No entry is at the name, or a directory on the way is missing.
    Missing,
    /// A symbolic link is at the name; it was not followed.
    Link,
}

/// One directory of a skill package, held open. `shown` is its path for messages.
pub(crate) struct PackageDir {
    fd: OwnedFd,
    shown: PathBuf,
}

impl PackageDir {
    /// Open `package`, creating what is missing. `home` is opened as it is,
    /// so a home that is itself a link is not a refusal; every component below
    /// it is opened without following a link, relative to the one before it.
    /// A package outside `home` is walked from the root, crossing only a
    /// system link (see [`Self::system_link`]).
    ///
    /// # Errors
    /// A component is a link or not a directory, or cannot be created or opened.
    pub(crate) fn open(home: Option<&Path>, package: &Path) -> Result<Self, WriteError> {
        Self::walk(home, package, true)?.ok_or_else(|| WriteError::Io {
            detail: format!("failed to open {}", package.display()),
        })
    }

    /// Open `package` as [`Self::open`] does, creating nothing. `None` when
    /// a component is missing.
    ///
    /// # Errors
    /// A component is a link or not a directory, or cannot be opened.
    pub(crate) fn open_existing(
        home: Option<&Path>,
        package: &Path,
    ) -> Result<Option<Self>, WriteError> {
        Self::walk(home, package, false)
    }

    fn walk(home: Option<&Path>, package: &Path, create: bool) -> Result<Option<Self>, WriteError> {
        let (start, relative, from_root) = match home.and_then(|home| {
            package
                .strip_prefix(home)
                .ok()
                .map(|relative| (home, relative, false))
        }) {
            Some(split) => split,
            None => (Path::new("/"), package, true),
        };
        let mut dir = match Self::open_start(start)? {
            Some(dir) => dir,
            None if !create => return Ok(None),
            None => return Err(errno_error("open", start, Errno::NOENT)),
        };
        let mut steps = VecDeque::new();
        for component in relative.components() {
            match component {
                Component::Normal(name) => steps.push_back(Step::Name(name.to_os_string())),
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(WriteError::Io {
                        detail: format!("refusing to install into {}", package.display()),
                    });
                }
            }
        }
        let mut links = 0;
        while let Some(step) = steps.pop_front() {
            let name = match step {
                Step::Name(name) => name,
                Step::Root => {
                    dir = Self::open_start(Path::new("/"))?
                        .ok_or_else(|| errno_error("open", Path::new("/"), Errno::NOENT))?;
                    continue;
                }
                Step::Parent => {
                    dir = dir.parent()?;
                    continue;
                }
            };
            if from_root && let Some(target) = dir.system_link(&name)? {
                links += 1;
                if links > MAX_SYSTEM_LINKS {
                    return Err(errno_error("open", package, Errno::LOOP));
                }
                for component in target.components().rev() {
                    match component {
                        Component::Normal(name) => steps.push_front(Step::Name(name.into())),
                        Component::RootDir => steps.push_front(Step::Root),
                        Component::ParentDir => steps.push_front(Step::Parent),
                        Component::CurDir | Component::Prefix(_) => {}
                    }
                }
                continue;
            }
            if create {
                dir = dir.subdir(&name)?;
            } else {
                match dir.existing(&name)? {
                    Some(next) => dir = next,
                    None => return Ok(None),
                }
            }
        }
        Ok(Some(dir))
    }

    /// Open the directory `name` inside this one without following a link,
    /// creating it first when it is missing.
    ///
    /// # Errors
    /// `name` is a link or not a directory, or cannot be created or opened.
    pub(crate) fn subdir(&self, name: &OsStr) -> Result<Self, WriteError> {
        if let Err(err) = mkdirat(&self.fd, name, Mode::from(0o777))
            && err != Errno::EXIST
        {
            return Err(errno_error("create", &self.shown.join(name), err));
        }
        self.open_dir(name, "create")?
            .ok_or_else(|| errno_error("create", &self.shown.join(name), Errno::NOENT))
    }

    /// Open the directory `name` inside this one without following a link,
    /// creating nothing. `None` when it is missing.
    ///
    /// # Errors
    /// `name` is a link or not a directory, or cannot be opened.
    pub(crate) fn existing(&self, name: &OsStr) -> Result<Option<Self>, WriteError> {
        self.open_dir(name, "read")
    }

    /// Open the directory `name` inside this one without following a link;
    /// `action` names the step in an error.
    fn open_dir(&self, name: &OsStr, action: &str) -> Result<Option<Self>, WriteError> {
        let shown = self.shown.join(name);
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match openat(&self.fd, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(err) => return Err(self.open_refusal(name, &shown, action, err)),
        };
        Ok(Some(Self { fd, shown }))
    }

    /// The error for a failed directory open of `name`: a link is named as one.
    fn open_refusal(&self, name: &OsStr, shown: &Path, action: &str, err: Errno) -> WriteError {
        // `O_NOFOLLOW` reports a link as `ELOOP`; with `O_DIRECTORY` some
        // systems report `ENOTDIR` first, so that case asks what the entry is.
        let link = err == Errno::LOOP
            || (err == Errno::NOTDIR
                && statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)
                    .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink));
        if link {
            WriteError::Io {
                detail: format!(
                    "refusing to install through the symbolic link {}",
                    shown.display()
                ),
            }
        } else {
            errno_error(action, shown, err)
        }
    }

    /// Read the package-relative `path` (`references/x.md`), opening each
    /// directory on the way inside this one and creating nothing.
    ///
    /// # Errors
    /// A directory on the way is a link or cannot be opened, or the file
    /// cannot be read.
    pub(crate) fn read_file(&self, path: &str) -> Result<FileRead, WriteError> {
        match path.split_once('/') {
            Some((dir, rest)) => match self.existing(OsStr::new(dir))? {
                Some(sub) => sub.read_file(rest),
                None => Ok(FileRead::Missing),
            },
            None => self.read_name(OsStr::new(path)),
        }
    }

    /// Read the file `name` in this directory without following a link.
    ///
    /// # Errors
    /// The file cannot be opened or read.
    pub(crate) fn read_name(&self, name: &OsStr) -> Result<FileRead, WriteError> {
        let shown = self.shown.join(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match openat(&self.fd, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(FileRead::Missing),
            // `O_NOFOLLOW` reports a link as `ELOOP`, or `EMLINK` on FreeBSD.
            Err(Errno::LOOP | Errno::MLINK) => return Ok(FileRead::Link),
            Err(err) => return Err(errno_error("read", &shown, err)),
        };
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .read_to_end(&mut bytes)
            .map_err(|error| WriteError::Io {
                detail: format!("failed to read {}: {error}", shown.display()),
            })?;
        Ok(FileRead::Bytes(bytes))
    }

    /// Every entry of this directory and its type, with a link reported as a
    /// link, sorted by name. An entry removed while it is listed is left out.
    ///
    /// # Errors
    /// The directory cannot be listed, or an entry cannot be inspected.
    pub(crate) fn entries(&self) -> Result<Vec<(OsString, FileType)>, WriteError> {
        use std::os::unix::ffi::OsStrExt;
        let mut listing =
            Dir::read_from(&self.fd).map_err(|err| errno_error("read", &self.shown, err))?;
        listing.rewind();
        let mut entries = Vec::new();
        for entry in listing {
            let entry = entry.map_err(|err| errno_error("read", &self.shown, err))?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes()).to_os_string();
            if name == "." || name == ".." {
                continue;
            }
            match statat(&self.fd, name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => entries.push((name, FileType::from_raw_mode(stat.st_mode))),
                Err(Errno::NOENT) => {}
                Err(err) => return Err(errno_error("inspect", &self.shown.join(&name), err)),
            }
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(entries)
    }

    /// Remove the file at the package-relative `path` without following a link.
    ///
    /// # Errors
    /// A directory on the way is missing, is a link, or cannot be opened, or
    /// the file cannot be removed.
    pub(crate) fn remove_file(&self, path: &str) -> Result<(), WriteError> {
        match path.split_once('/') {
            Some((dir, rest)) => match self.existing(OsStr::new(dir))? {
                Some(sub) => sub.remove_file(rest),
                None => Err(errno_error("remove", &self.shown.join(path), Errno::NOENT)),
            },
            None => unlinkat(&self.fd, path, AtFlags::empty())
                .map_err(|err| errno_error("remove", &self.shown.join(path), err)),
        }
    }

    /// Remove the file `name` in this directory without following a link at
    /// the name. `false` when nothing is there.
    ///
    /// # Errors
    /// The entry cannot be removed for another reason.
    pub(crate) fn remove_if_present(&self, name: &str) -> Result<bool, WriteError> {
        match unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(err) => Err(errno_error("remove", &self.shown.join(name), err)),
        }
    }

    /// Remove the directory at the package-relative `path` when it is empty.
    /// `false` when it holds an entry, is missing, or is not a directory (a
    /// link at the name is left in place).
    ///
    /// # Errors
    /// A directory on the way is a link or cannot be opened, or the directory
    /// cannot be removed for another reason.
    pub(crate) fn remove_empty_dir(&self, path: &str) -> Result<bool, WriteError> {
        match path.split_once('/') {
            Some((dir, rest)) => match self.existing(OsStr::new(dir))? {
                Some(sub) => sub.remove_empty_dir(rest),
                None => Ok(false),
            },
            None => match unlinkat(&self.fd, path, AtFlags::REMOVEDIR) {
                Ok(()) => Ok(true),
                Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOENT | Errno::NOTDIR) => Ok(false),
                Err(err) => Err(errno_error("remove", &self.shown.join(path), err)),
            },
        }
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

/// The walk's start, its parent steps, and the system links it may cross.
#[path = "skill_install_dir_links.rs"]
mod skill_install_dir_links;

#[cfg(test)]
#[path = "skill_install_dir_tests.rs"]
mod tests;
