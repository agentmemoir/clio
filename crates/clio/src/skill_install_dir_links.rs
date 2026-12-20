// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the opens of a package walk that are not a
//! plain name below the held directory: the directory the walk starts from, the
//! root an absolute link target restarts at, and the system link a walk from the
//! root may cross.
//!
//! ## Owns
//! - The bound on system links one walk may cross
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
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, readlinkat, statat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The system links one walk may cross before it is refused as a loop.
pub(super) const MAX_SYSTEM_LINKS: usize = 40;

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

    /// The root directory, where the walk goes on after a link whose target
    /// is absolute.
    ///
    /// # Errors
    /// The root cannot be opened.
    pub(super) fn root() -> Result<Self, WriteError> {
        let root = Path::new("/");
        Self::open_start(root)?.ok_or_else(|| errno_error("open", root, Errno::NOENT))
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
        let Ok(link) = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
            return Ok(None);
        };
        let held = fstat(&self.fd).map_err(|err| errno_error("inspect", &self.shown, err))?;
        let only_root = !rustix::process::geteuid().is_root()
            && FileType::from_raw_mode(link.st_mode) == FileType::Symlink
            && link.st_uid == 0
            && held.st_uid == 0
            && held.st_mode & 0o022 == 0;
        if !only_root {
            return Ok(None);
        }
        let target = readlinkat(&self.fd, name, Vec::new())
            .map_err(|err| errno_error("read", &self.shown.join(name), err))?;
        Ok(Some(PathBuf::from(OsString::from_vec(target.into_bytes()))))
    }
}

#[cfg(test)]
#[path = "skill_install_dir_links_tests.rs"]
mod tests;
