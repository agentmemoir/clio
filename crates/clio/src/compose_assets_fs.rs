// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for resolving one compose-root entry once and doing every
//! later operation on that same held object: the directory walk, the leaf open, the read,
//! the backup, and the rewrite.
//!
//! ## Owns
//! - `Root`, the held compose root, and the no-follow walk that reaches a parent directory
//! - `HeldFile`, the one leaf named by its parent and its bare name, held as absent when the
//!   name is not there (nothing is created to hold it)
//! - The identity check that says the held object is still the one at that name
//! - The sibling backup, written whole and linked in under a name that is not taken
//! - The rewrite: a synced file beside the leaf, renamed over it (or linked in when the leaf
//!   was absent), so the name holds the old whole file or the new whole file
//!
//! ## Does not own
//! - Which assets are materialized and what they contain (see `compose_assets`)
//! - The warning text and the error the caller reports (see `compose_assets`)
//! - Compose-root resolution and clobber protection (see `compose_cli`)
//!
//! ## Boundary
//!
//! Changes to how a compose-root entry is opened, read, backed up, or replaced should
//! normally require changes here. Changes to the materialized set should not require
//! changes here.
//!
//! Why the held form: a path checked then read or written resolves its ancestors again,
//! so a component swapped for a symlink in between redirects the operation. One walk into
//! a descriptor, then a bare name relative to it, keeps every operation on the object the
//! walk reached; the identity check refuses a name that changed under the held descriptor.
//!
//! Keep this module focused on one held file inside the compose root.

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, SeekFrom, Stat, fchmod, fstat, fsync, linkat, mkdirat, open,
    openat, renameat, seek, statat, unlinkat,
};
use rustix::io::{Errno, read, write};
use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How many numbered backup names are tried before the backup is reported as failed.
const MAX_BACKUP_ATTEMPTS: u32 = 64;

/// The held compose root. Every walk starts here, so no later operation resolves an
/// ancestor of the root again.
pub(crate) struct Root {
    fd: OwnedFd,
    shown: PathBuf,
}

impl Root {
    /// Open `root` once. The path is canonicalized first, so a root reached through a
    /// symlinked ancestor such as macOS `/tmp` still opens, and the descriptor is the one
    /// every later operation names.
    pub(crate) fn open(root: &Path) -> Result<Self, String> {
        let resolved = std::fs::canonicalize(root)
            .map_err(|err| format!("cannot create {}: {err}", root.display()))?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let fd = open(resolved.as_path(), flags, Mode::empty())
            .map_err(|err| format!("cannot create {}: {err}", root.display()))?;
        Ok(Self {
            fd,
            shown: root.to_path_buf(),
        })
    }

    /// Walk `relative_parent` from the held root and hold the directory it reaches. Each
    /// component is opened once, without following a link, so a component swapped after
    /// the walk is not the one a later bare name reaches. A missing component is created
    /// and then opened as one step.
    pub(crate) fn parent(&self, relative_parent: &Path) -> Result<OwnedFd, String> {
        let mut dir = self
            .fd
            .try_clone()
            .map_err(|err| format!("cannot create {}: {err}", self.shown.display()))?;
        let mut walked = self.shown.clone();
        for component in relative_parent.components() {
            match component {
                std::path::Component::Normal(name) => {
                    walked.push(name);
                    dir = step(&dir, name, &walked)?;
                }
                std::path::Component::CurDir => {}
                _ => {
                    return Err(format!(
                        "refuses {}: a compose asset path has only plain components",
                        relative_parent.display()
                    ));
                }
            }
        }
        Ok(dir)
    }

    /// Hold the leaf `name` in the held `parent`. An existing name is opened without
    /// following a link and without truncating it, and the returned object records the
    /// identity of the file that was opened. A missing name is held as absent: nothing is
    /// created here, so a run that stops after this leaves no empty file under the name.
    pub(crate) fn hold(parent: OwnedFd, name: &OsStr, shown: &Path) -> Result<HeldFile, String> {
        let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match openat(&parent, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => {
                return Ok(HeldFile {
                    fd: None,
                    parent,
                    name: name.to_os_string(),
                    stat: None,
                });
            }
            Err(err) => return Err(format!("cannot write {}: {err}", shown.display())),
        };
        let stat = fstat(&fd).map_err(|err| format!("cannot write {}: {err}", shown.display()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(format!(
                "refuses {}: it is not a regular file",
                shown.display()
            ));
        }
        if stat.st_nlink != 1 {
            return Err(format!(
                "refuses {}: it has {} hard links, so another name outside the root shares the file",
                shown.display(),
                stat.st_nlink
            ));
        }
        Ok(HeldFile {
            fd: Some(fd),
            parent,
            name: name.to_os_string(),
            stat: Some(stat),
        })
    }

    /// The type of the entry `relative` names, or `None` when nothing is named there. The
    /// parents are walked without following a link and the leaf is inspected without
    /// following one, so the answer is the entry a later operation would reach.
    pub(crate) fn entry_type(&self, relative: &Path) -> Result<Option<FileType>, String> {
        let (parent_path, name) = split(relative)?;
        let parent = self.parent(parent_path)?;
        match statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
            Err(Errno::NOENT) => Ok(None),
            Err(err) => Err(format!("cannot inspect {}: {err}", relative.display())),
        }
    }
}

/// One leaf named by the directory descriptor it was opened from and its bare name. Every
/// operation acts on the parent descriptor and that bare name, or on the descriptor of the
/// file it holds. A leaf that was not there is held as absent: `fd` and `stat` are `None`.
pub(crate) struct HeldFile {
    fd: Option<OwnedFd>,
    parent: OwnedFd,
    name: OsString,
    stat: Option<Stat>,
}

impl HeldFile {
    /// Whether the name was absent when it was held, so the file is new and holds no
    /// earlier content.
    pub(crate) fn was_absent(&self) -> bool {
        self.stat.is_none()
    }

    /// Read every byte of the held file from the start. An absent leaf has no bytes.
    pub(crate) fn read_all(&self, shown: &Path) -> Result<Vec<u8>, String> {
        let Some(fd) = &self.fd else {
            return Ok(Vec::new());
        };
        seek(fd, SeekFrom::Start(0))
            .map_err(|err| format!("cannot read {}: {err}", shown.display()))?;
        let mut bytes = Vec::new();
        let mut buf = [0_u8; 8192];
        loop {
            match read(fd, &mut buf[..]) {
                Ok(0) => break,
                Ok(read) => bytes.extend_from_slice(&buf[..read]),
                Err(Errno::INTR) => {}
                Err(err) => return Err(format!("cannot read {}: {err}", shown.display())),
            }
        }
        Ok(bytes)
    }

    /// Whether the name still resolves to the file this object holds, or is still absent
    /// when it was held absent. A name that was swapped for another file, or removed, is
    /// not the object that was read.
    pub(crate) fn still_named(&self, shown: &Path) -> Result<bool, String> {
        match statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(self
                .stat
                .as_ref()
                .is_some_and(|held| held.st_dev == stat.st_dev && held.st_ino == stat.st_ino)),
            Err(Errno::NOENT) => Ok(self.stat.is_none()),
            Err(err) => Err(format!("cannot inspect {}: {err}", shown.display())),
        }
    }

    /// Write `bytes` to a synced owner-only file beside the held name, then link that file
    /// in under the first backup name that is not taken. The backup name has the visible
    /// backup shape; a taken name is skipped, never overwritten. Returns the created bare
    /// name. A run that stops part-way leaves no entry under a backup name.
    pub(crate) fn backup(
        &self,
        bytes: &[u8],
        stamp: u64,
        shown: &Path,
    ) -> Result<OsString, String> {
        let base = backup_name(Path::new(&self.name), stamp);
        let Some(base_name) = base.file_name() else {
            return Err(format!("cannot back up {}: no file name", shown.display()));
        };
        let base_name = base_name.to_os_string();
        let (staged, _) = stage(&self.parent, &base_name, bytes, "back up", shown)?;
        let linked = self.link_backup(&staged, &base_name, shown);
        let _ = unlinkat(&self.parent, &staged, AtFlags::empty());
        linked
    }

    /// Link the staged file in under the first free backup name, starting at `base_name`.
    fn link_backup(
        &self,
        staged: &OsStr,
        base_name: &OsStr,
        shown: &Path,
    ) -> Result<OsString, String> {
        for attempt in 0..=MAX_BACKUP_ATTEMPTS {
            let candidate = match attempt {
                0 => base_name.to_os_string(),
                n => OsString::from(format!("{}-{n}", base_name.to_string_lossy())),
            };
            match linkat(
                &self.parent,
                staged,
                &self.parent,
                &candidate,
                AtFlags::empty(),
            ) {
                Ok(()) => {
                    let _ = fsync(&self.parent);
                    return Ok(candidate);
                }
                Err(Errno::EXIST) => {}
                Err(err) => return Err(format!("cannot back up {}: {err}", shown.display())),
            }
        }
        Err(format!(
            "cannot back up {}: no free backup name",
            shown.display()
        ))
    }

    /// Replace every byte of the held name with `bytes`, and report whether the name still
    /// resolves to the file that was written. The bytes go to a synced file beside the leaf
    /// with the leaf's mode, which is renamed over it (or linked in when the leaf was absent),
    /// so the name holds the old whole file or the new whole file, never a truncated one.
    /// Returns `Ok(false)` without writing when the name no longer resolves to the held file.
    pub(crate) fn rewrite(&mut self, bytes: &[u8], shown: &Path) -> Result<bool, String> {
        if !self.still_named(shown)? {
            return Ok(false);
        }
        let mode = self
            .stat
            .as_ref()
            .map_or(Mode::from_raw_mode(0o644), |stat| {
                Mode::from_raw_mode(stat.st_mode & 0o7777)
            });
        let (staged, fd) = stage(&self.parent, &self.name, bytes, "write", shown)?;
        let placed = fchmod(&fd, mode)
            .map_err(|err| format!("cannot write {}: {err}", shown.display()))
            .and_then(|()| self.place(&staged, shown));
        let _ = unlinkat(&self.parent, &staged, AtFlags::empty());
        if !placed? {
            return Ok(false);
        }
        let stat = fstat(&fd).map_err(|err| format!("cannot write {}: {err}", shown.display()))?;
        self.fd = Some(fd);
        self.stat = Some(stat);
        let _ = fsync(&self.parent);
        self.still_named(shown)
    }

    /// Move the staged file under the held name: a rename over the held file, or a link when
    /// the name was absent. `Ok(false)` means the name changed underfoot.
    fn place(&self, staged: &OsStr, shown: &Path) -> Result<bool, String> {
        let placed = if self.stat.is_some() {
            renameat(&self.parent, staged, &self.parent, &self.name)
        } else {
            linkat(
                &self.parent,
                staged,
                &self.parent,
                &self.name,
                AtFlags::empty(),
            )
        };
        match placed {
            Ok(()) => Ok(true),
            Err(Errno::EXIST | Errno::NOENT) => Ok(false),
            Err(err) => Err(format!("cannot write {}: {err}", shown.display())),
        }
    }
}

/// Write `bytes` to a new owner-only file beside the leaf named `base`, sync it, and return its
/// bare name and its descriptor. The name is unique to this process and call; a name already
/// taken is skipped. A file that cannot be written or synced is removed again.
fn stage(
    parent: &OwnedFd,
    base: &OsStr,
    bytes: &[u8],
    action: &str,
    shown: &Path,
) -> Result<(OsString, OwnedFd), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    loop {
        let mut name = OsString::from(".");
        name.push(base);
        name.push(format!(
            ".{}.{}.new",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match openat(parent, &name, flags, Mode::from(0o600)) {
            Ok(fd) => {
                let synced = write_all(&fd, bytes, action, shown).and_then(|()| {
                    fsync(&fd).map_err(|err| format!("cannot {action} {}: {err}", shown.display()))
                });
                if let Err(err) = synced {
                    let _ = unlinkat(parent, &name, AtFlags::empty());
                    return Err(err);
                }
                return Ok((name, fd));
            }
            Err(Errno::EXIST) => {}
            Err(err) => return Err(format!("cannot {action} {}: {err}", shown.display())),
        }
    }
}

/// Split a relative compose asset path into its parent components and its leaf name.
pub(crate) fn split(relative: &Path) -> Result<(&Path, &OsStr), String> {
    let Some(name) = relative.file_name() else {
        return Err(format!(
            "{} is not a compose asset file path",
            relative.display()
        ));
    };
    Ok((relative.parent().unwrap_or_else(|| Path::new("")), name))
}

/// The visible backup name for `path` at `stamp`: the extension keeps its bytes, the
/// backup suffix is appended, and the name stays beside the file. Tests call this with a
/// fixed stamp so they never read the wall clock.
pub(crate) fn backup_name(path: &Path, stamp: u64) -> PathBuf {
    path.with_extension(format!(
        "{}.bak-{stamp}",
        path.extension().unwrap_or_default().to_string_lossy()
    ))
}

/// Open one path component relative to the directory already held, creating a missing one
/// first. A symlink or a non-directory is refused; the check and the open name the same
/// entry because the open itself is the check.
fn step(dir: &OwnedFd, name: &OsStr, shown: &Path) -> Result<OwnedFd, String> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(Errno::NOENT) => {
            match mkdirat(dir, name, Mode::from(0o755)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(err) => return Err(format!("cannot create {}: {err}", shown.display())),
            }
            openat(dir, name, flags, Mode::empty()).map_err(|err| step_error(err, shown))
        }
        Err(err) => Err(step_error(err, shown)),
    }
}

/// The refusal a component open receives, naming a symlink as the reason when it is one.
fn step_error(err: Errno, shown: &Path) -> String {
    match err {
        Errno::LOOP => format!(
            "refuses the symlink at {}: every path component must be a real directory",
            shown.display()
        ),
        Errno::NOTDIR => format!("cannot create {}: it is not a directory", shown.display()),
        _ => format!("cannot create {}: {err}", shown.display()),
    }
}

/// Write every byte to the held descriptor.
fn write_all(fd: &OwnedFd, mut bytes: &[u8], action: &str, shown: &Path) -> Result<(), String> {
    while !bytes.is_empty() {
        match write(fd, bytes) {
            Ok(0) => {
                return Err(format!(
                    "cannot {action} {}: wrote zero bytes",
                    shown.display()
                ));
            }
            Ok(written) => bytes = &bytes[written..],
            Err(Errno::INTR) => {}
            Err(err) => return Err(format!("cannot {action} {}: {err}", shown.display())),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "compose_assets_fs_permissions_tests.rs"]
mod permissions_tests;
#[cfg(test)]
#[path = "compose_assets_fs_tests.rs"]
mod tests;
