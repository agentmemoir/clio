// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for placing a staged key store, with or without a
//! database swap: the hold, the choice between a merge into the key store in
//! place and a replacement, the validation, the sidecar rule, the copy-then-swap
//! fallback, and the outcome the caller reports.
//!
//! ## Owns
//! - `KeyStoreHold`, taken before a restore replaces anything, and the
//!   `KeySwapReport` its placement returns
//! - The check that the entry renamed into place is the staged file held open
//! - The staged-then-swapped sequence for a key that does not already sit
//!   beside its destination
//!
//! ## Does not own
//! - The merge itself, and which key store in place can be kept (see
//!   `restore_key_merge`)
//! - The SQLite store swap that calls it (see `restore_swap`)
//! - The lock file behind the hold (see `clio-config`'s `place_new`)
//! - The archive the staged key came from (see `clio-backup`)
//!
//! ## Boundary
//!
//! Changes to how a key store is placed should normally require changes here.
//! Changes to the store swap sequence should not.
//!
//! Keep this module focused on placing one key store.

use crate::restore_key_merge::KeyMerge;
use crate::restore_swap::{KeyPlacement, refuse_not_a_key_store, remove_sidecars};
use clio_types::AmError;
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::Path;

/// The outcome of a key-store swap: placed, or the failure to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySwapReport {
    /// Whether the archive's keys are in the key store, merged into the one in
    /// place or as the whole file.
    pub replaced: bool,
    /// What stopped the placement, when something did.
    pub failure: Option<String>,
}

impl KeySwapReport {
    /// Whether the swap did not happen.
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.failure.is_some()
    }
}

/// One key placement with the hold on its directory's names.
///
/// A run that creates a key store there waits for this hold where the kernel
/// cannot keep it from replacing the restored one. Only this type places a key
/// store, so a restore has to take the hold first. It takes it before it
/// replaces the database: a hold that cannot be taken then refuses the whole
/// restore, not only its last step.
#[derive(Debug)]
pub struct KeyStoreHold<'a> {
    key: &'a KeyPlacement,
    /// The merge into the key store in place, or `None` when none can be kept.
    merge: Option<KeyMerge>,
    _names: clio_config::auth_tokens_lock::ExclusiveHold,
}

impl<'a> KeyStoreHold<'a> {
    /// Take the hold for `key`, waiting a bounded time for another run, and
    /// prepare the merge into the key store in place.
    ///
    /// # Errors
    /// The destination's directory does not exist, the lock file cannot be
    /// opened or locked, another run keeps the hold, or the key store in place
    /// or the staged one cannot be read ([`KeyMerge::prepare`]).
    pub fn take(key: &'a KeyPlacement) -> Result<Self, AmError> {
        let names = clio_config::hold_directory_names(&key.destination)?;
        let merge = KeyMerge::prepare(&key.staged, &key.destination)?;
        Ok(Self {
            key,
            merge,
            _names: names,
        })
    }

    /// Put the staged keys into the key store in place, or place the staged file
    /// when there is none to keep, under this hold.
    #[must_use]
    pub fn place(&self) -> KeySwapReport {
        let KeyPlacement {
            staged,
            destination,
        } = self.key;
        let Some(merge) = &self.merge else {
            return place_staged_key(staged, destination);
        };
        let failure = merge.apply().err().map(|error| {
            format!(
                "the key store at {} was not changed: {}",
                destination.display(),
                error.message
            )
        });
        KeySwapReport {
            replaced: failure.is_none(),
            failure,
        }
    }
}

/// Replace the live key store with the staged one, with or without a database
/// swap. The caller has the hold on the destination's directory.
///
/// This is the key step of a restore that does not rename a database file: the
/// row load and the key swap are separate concerns, and the key member travels
/// exactly as it does for SQLite. The staged key is checked to be a SQLite
/// key-store database, the destination's sidecars go first, and a staged key
/// that does not already sit beside its destination is copied into that
/// directory (so the rename stays on one filesystem) before it is renamed over
/// the destination. The staged copy removes itself on every failure path, and a
/// failure is reported, not returned: the caller decides whether it is a
/// partial restore.
fn place_staged_key(staged: &Path, destination: &Path) -> KeySwapReport {
    let unreplaced = |reason: String| KeySwapReport {
        replaced: false,
        failure: Some(format!(
            "the key store at {} was not replaced: {reason}",
            destination.display()
        )),
    };
    // The staged key is held open as the entry at its name, a link there
    // refused, and the swap places that held file or nothing: an entry put at
    // the staged name after this open is caught after the rename.
    let held = match clio_config::open_read_no_follow(staged) {
        Ok(file) => file,
        Err(error) => {
            return unreplaced(format!(
                "the staged key store {} could not be opened: {error}",
                staged.display()
            ));
        }
    };
    if let Err(error) = refuse_not_a_key_store(staged) {
        return unreplaced(error.message);
    }
    // The same rule as the store, on the one file it would otherwise skip: the
    // key store is a SQLite database too, and SQLite replays a journal it finds
    // beside a database by name. A hot journal left by the old key store would
    // be rolled against the new file that takes its name.
    if let Err(error) = remove_sidecars(destination) {
        return unreplaced(error.message);
    }
    place_held(&held, staged, destination)
}

/// Rename the staged key over the destination, then confirm the held file is
/// what landed there.
///
/// A rename across filesystems fails, so a staged key that does not already
/// sit in the destination's directory is copied there from the held file and
/// renamed from there. On Windows the held handle shares no delete access, so
/// the rename fails and the key always goes through the copy.
fn place_held(held: &File, staged: &Path, destination: &Path) -> KeySwapReport {
    match std::fs::rename(staged, destination) {
        Ok(()) => confirm_placed(held, destination),
        Err(_) => copy_then_swap(held, destination),
    }
}

/// Report the swap done when the entry at `destination` is the file `held`
/// has open. Anything else (a link, or another file put at the staged name
/// between the checks and the rename) is removed and reported, so it is never
/// left as the key store.
fn confirm_placed(held: &File, destination: &Path) -> KeySwapReport {
    if is_held_entry(held, destination).unwrap_or(false) {
        return KeySwapReport {
            replaced: true,
            failure: None,
        };
    }
    let _ = std::fs::remove_file(destination);
    KeySwapReport {
        replaced: false,
        failure: Some(format!(
            "the key store at {} was not replaced: the entry renamed into place is not the \
             staged key store that was checked, so it was removed",
            destination.display()
        )),
    }
}

/// Whether the entry at `path` itself, not followed, is the file `held` has
/// open. Windows has no stable file id in the standard library, so there a
/// regular file at the name is enough: the held handle shares no delete
/// access, so the staged entry cannot be swapped while it is held.
fn is_held_entry(held: &File, path: &Path) -> std::io::Result<bool> {
    let placed = std::fs::symlink_metadata(path)?;
    if !placed.file_type().is_file() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let held = held.metadata()?;
        Ok(placed.dev() == held.dev() && placed.ino() == held.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = held;
        Ok(true)
    }
}

/// Copy the held staged key into the destination's directory, then rename it.
fn copy_then_swap(held: &File, destination: &Path) -> KeySwapReport {
    let Some(dir) = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
    else {
        return KeySwapReport {
            replaced: false,
            failure: Some(format!(
                "the key store destination {} has no directory to stage the swap in",
                destination.display()
            )),
        };
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let temp = dir.join(format!(".clio-key-swap-{}-{nanos}", std::process::id()));
    copy_then_swap_at(held, destination, &temp)
}

/// Copy the held staged key to `temp`, then rename `temp` over the destination.
///
/// `temp` is a parameter so a test can plant an entry at the exact path the
/// staging create will pick. The create, the copy, the cleanup and the rename
/// all live here, so the exclusive-create rule the swap depends on is exercised
/// through the swap itself, not only through `create_staging_file`.
fn copy_then_swap_at(held: &File, destination: &Path, temp: &Path) -> KeySwapReport {
    // `copy_then_swap` refuses a destination with no directory before it calls
    // this; the lookup here only names that directory in a failure.
    let dir = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new(""));
    let mut staged_copy = match create_staging_file(temp) {
        Ok(file) => file,
        Err(error) => {
            return KeySwapReport {
                replaced: false,
                failure: Some(format!(
                    "the key store could not be staged beside {}: {error}",
                    dir.display()
                )),
            };
        }
    };
    // The copy reads the held file from its start, so the bytes are the ones
    // checked, whatever now sits at the staged name.
    let copied = (&*held)
        .seek(SeekFrom::Start(0))
        .and_then(|_| std::io::copy(&mut &*held, &mut staged_copy));
    if let Err(error) = copied {
        drop(staged_copy);
        let _ = std::fs::remove_file(temp);
        return KeySwapReport {
            replaced: false,
            failure: Some(format!(
                "the key store could not be staged beside {}: {error}",
                dir.display()
            )),
        };
    }
    match std::fs::rename(temp, destination) {
        Ok(()) => confirm_placed(&staged_copy, destination),
        Err(error) => {
            let _ = std::fs::remove_file(temp);
            KeySwapReport {
                replaced: false,
                failure: Some(format!(
                    "the key store at {} was not replaced: {error}",
                    destination.display()
                )),
            }
        }
    }
}

/// Create the staging file the copied key is written into, and nothing else.
///
/// The temp path is predictable, so this never writes through whatever is
/// already there: an exclusive create fails with `AlreadyExists` instead of
/// following a symlink or truncating a planted file. The open goes through
/// the store's no-follow options, so on Windows it names a link or junction
/// at the path itself, a dangling one included, and does not rely on how the
/// standard library opens an exclusive create. The key material is
/// owner-only from the first byte, and there is no retry and no parent
/// creation, so a failure is the caller's to report.
fn create_staging_file(path: &Path) -> std::io::Result<File> {
    crate::sqlite_path::no_follow_options()
        .create_new(true)
        .write(true)
        .open(path)
}

#[cfg(test)]
#[path = "restore_key_swap_tests.rs"]
mod restore_key_swap_tests;

#[cfg(all(test, unix))]
#[path = "restore_key_swap_held_tests.rs"]
mod restore_key_swap_held_tests;
