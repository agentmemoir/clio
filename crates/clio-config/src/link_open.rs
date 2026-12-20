// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for opening the entry at a path, never what a
//! symbolic link or junction at the final name points at, where the platform
//! has no `O_NOFOLLOW`. On Windows the open names a link or junction itself,
//! and the handle it returns is then refused, as `O_NOFOLLOW` refuses a link
//! on macOS and Linux.
//!
//! ## Owns
//! - [`open_entry`], the open of the entry at a path
//! - [`is_link_refusal`], which tells a refused link from other open errors
//! - [`open_read_no_follow`], the read-only open of a staged or extracted
//!   file, re-exported for the crates that read archive members
//!
//! ## Does not own
//! - The Unix opens, which pass `O_NOFOLLOW` at each call site
//! - What a caller reports for a refused link
//!
//! Keep this module focused on the link rule of one open.

use std::io;
use std::{fs, path::Path};

/// The error [`open_entry`] returns for a link or junction at the path.
#[cfg(not(unix))]
#[derive(Debug)]
struct LinkRefused;

#[cfg(not(unix))]
impl std::fmt::Display for LinkRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("it is a link or junction")
    }
}

#[cfg(not(unix))]
impl std::error::Error for LinkRefused {}

/// Open `path` with `options` as the entry at the path, and refuse a link or
/// junction there.
///
/// On Windows the open carries `FILE_FLAG_OPEN_REPARSE_POINT`, so a link or
/// junction is opened itself, nothing is created or read through it, and it is
/// then refused. It also carries `FILE_FLAG_BACKUP_SEMANTICS`, without which a
/// directory junction cannot be opened at all and would fail as access denied
/// instead of as a refused link; a plain directory at the path is refused as
/// one. Other reparse points (a cloud placeholder, a deduplicated
/// file) are ordinary files, so they are opened again without the flag, which
/// lets their filter supply the content. The first handle shares no delete
/// access and stays open across that second open, so the entry it judged
/// cannot be renamed or replaced by a link in between.
///
/// On Unix this is the open itself: the caller passes `O_NOFOLLOW`.
///
/// # Errors
/// What the open reports, or an error [`is_link_refusal`] recognises when the
/// entry is a link or junction.
pub(crate) fn open_entry(options: &mut fs::OpenOptions, path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        let file = options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let meta = file.metadata()?;
        // `is_symlink` is true for name-surrogate tags only: links and junctions.
        if meta.file_type().is_symlink() {
            return Err(io::Error::other(LinkRefused));
        }
        if meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                "it is a directory, not a file",
            ));
        }
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            // The entry is judged again through a handle that shares no
            // delete access and is held across the reopen, so it cannot be
            // renamed or replaced by a link in between.
            let held = options.share_mode(0x1 | 0x2).open(path)?;
            if held.metadata()?.file_type().is_symlink() {
                return Err(io::Error::other(LinkRefused));
            }
            return options
                .custom_flags(0)
                .share_mode(0x1 | 0x2 | 0x4)
                .open(path);
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    {
        options.open(path)
    }
}

/// Open the file at `path` for reading, and refuse a link or junction at its
/// name.
///
/// On Unix the open passes `O_NOFOLLOW | O_NONBLOCK`, so a link at the name is
/// refused and a FIFO does not block the open. On Windows the open goes through
/// [`open_entry`], and the handle shares no delete access: while it is held,
/// the entry it judged cannot be renamed or replaced by a link, so a second open
/// of the same path (SQLite's own) reaches that entry.
///
/// # Errors
/// What the open reports, or a refused link, which [`is_link_refusal`]
/// recognises.
pub fn open_read_no_follow(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0x1 | 0x2);
    }
    open_entry(&mut options, path)
}

/// Whether an open error is a refused link: `ELOOP` from `O_NOFOLLOW` on
/// Unix, or the refusal of [`open_entry`] elsewhere.
#[must_use]
pub(crate) fn is_link_refusal(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        err.get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<LinkRefused>)
    }
}

#[cfg(all(test, windows))]
#[path = "link_open_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "link_open_unix_tests.rs"]
mod unix_tests;
