// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the steps of a package walk that are not a
//! plain name: the directory the walk starts from, a `..` in a link target, and
//! the system link a walk from the root may cross.
//!
//! ## Owns
//! - `Step` and the bound on system links one walk may cross
//! - The rule for a system link: a link only root can make or change
//!
//! ## Does not own
//! - The walk itself and every later read, write, or removal (`skill_install_dir`)
//!
//! ## Boundary
//!
//! Changes to which links a walk may cross should normally require changes
//! here. Changes to what is done in the held directory should not.
//!
//! Keep this module focused on the links a package walk crosses.

use super::{PackageDir, errno_error};
use crate::agent_harness_write::WriteError;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, openat, readlinkat, statat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The system links one walk may cross before it is refused as a loop.
pub(super) const MAX_SYSTEM_LINKS: usize = 40;

/// One step of a walk: a name to open, or a link target's root or parent.
pub(super) enum Step {
    Name(OsString),
    Root,
    Parent,
}

impl PackageDir {
    /// Open the directory a walk starts from, following a link there.
    /// `None` when it is missing.
    pub(super) fn open_start(start: &Path) -> Result<Option<Self>, WriteError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        match open(start, flags, Mode::empty()) {
            Ok(fd) => Ok(Some(Self {
                fd,
                shown: start.to_path_buf(),
            })),
            Err(Errno::NOENT) => Ok(None),
            Err(err) => Err(errno_error("open", start, err)),
        }
    }

    /// The target of the link `name` in this directory when only root can have
    /// made or changed it: the link and this directory are owned by root, no
    /// group or other account can write this directory, and this process is
    /// not root. `None` for every other entry, which the walk then opens
    /// without following a link.
    ///
    /// # Errors
    /// This directory cannot be inspected, or the link cannot be read.
    pub(super) fn system_link(&self, name: &OsStr) -> Result<Option<PathBuf>, WriteError> {
        use std::os::unix::ffi::OsStringExt;
        if rustix::process::geteuid().is_root() {
            return Ok(None);
        }
        let Ok(link) = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
            return Ok(None);
        };
        if FileType::from_raw_mode(link.st_mode) != FileType::Symlink || link.st_uid != 0 {
            return Ok(None);
        }
        let held = fstat(&self.fd).map_err(|err| errno_error("inspect", &self.shown, err))?;
        if held.st_uid != 0 || held.st_mode & 0o022 != 0 {
            return Ok(None);
        }
        let target = readlinkat(&self.fd, name, Vec::new())
            .map_err(|err| errno_error("read", &self.shown.join(name), err))?;
        Ok(Some(PathBuf::from(OsString::from_vec(target.into_bytes()))))
    }

    /// The parent of this directory, for a `..` in a system link's target.
    ///
    /// # Errors
    /// The parent cannot be opened.
    pub(super) fn parent(&self) -> Result<Self, WriteError> {
        let shown = self.shown.parent().unwrap_or(Path::new("/")).to_path_buf();
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(&self.fd, "..", flags, Mode::empty())
            .map_err(|err| errno_error("open", &shown, err))?;
        Ok(Self { fd, shown })
    }
}

#[cfg(test)]
#[path = "skill_install_dir_links_tests.rs"]
mod tests;
