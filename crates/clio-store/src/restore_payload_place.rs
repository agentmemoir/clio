// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for placing the staged SQLite payload a restore
//! checked, or nothing: the payload is held open as the entry at its name
//! before the checks, renamed over the store, and the entry that landed is
//! confirmed to be the held file.
//!
//! ## Owns
//! - `hold_payload` and `place_held_payload`
//! - The report of a swap whose renamed entry was not the checked payload
//!
//! ## Does not own
//! - The swap sequence around the placement (see `restore_swap`)
//! - The key-store placement (see `restore_key_swap`)
//!
//! ## Boundary
//!
//! Changes to how the placed payload is confirmed should normally require
//! changes here. Changes to the swap order should not.

use crate::migrate::map_db_err;
use crate::restore_swap::SwapReport;
use clio_types::{AmError, ErrorCode};
use std::fs::File;
use std::path::{Path, PathBuf};

/// The step name reported when the entry renamed over the store was not the
/// staged payload that was checked.
pub(crate) const FAILED_STEP_STORE: &str = "placing the restored store";

/// Open the staged payload as the entry at its name, a link there refused, and
/// return it with its size. The checks and the placement are then about this
/// one file, whatever is put at the staged name later.
///
/// # Errors
/// No payload at the name, a link or a non-file there, or the open fails.
pub(crate) fn hold_payload(staged: &Path) -> Result<(File, u64), AmError> {
    let held = clio_config::open_read_no_follow(staged).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return AmError::new(
                ErrorCode::NotFound,
                format!("no payload at {} to check", staged.display()),
            );
        }
        map_db_err(
            &format!("opening the staged payload {}", staged.display()),
            error,
        )
    })?;
    let metadata = held
        .metadata()
        .map_err(|error| map_db_err(&format!("measuring {}", staged.display()), error))?;
    if !metadata.is_file() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "the staged payload {} is not a regular file",
                staged.display()
            ),
        ));
    }
    Ok((held, metadata.len()))
}

/// Rename the staged payload over `target`, then confirm the held file is the
/// entry that landed there.
///
/// Returns `Ok(None)` when it is. `Ok(Some(failure))` means the rename moved
/// another entry (one put at the staged name after the checks) over the store;
/// that entry is removed, never left as the store, and the failure says so.
///
/// # Errors
/// The rename fails; nothing is replaced.
pub(crate) fn place_held_payload(
    held: File,
    staged: &Path,
    target: &Path,
) -> Result<Option<String>, AmError> {
    // On Windows the held handle shares no delete access, so the rename would
    // fail while it is open. There it is closed first, and only a regular file
    // (not a link) at the target is confirmed: the standard library has no
    // stable file id on Windows.
    #[cfg(not(unix))]
    drop(held);
    std::fs::rename(staged, target).map_err(|error| {
        map_db_err(
            &format!("placing the staged payload over {}", target.display()),
            error,
        )
    })?;
    #[cfg(unix)]
    let placed = is_held_entry(&held, target);
    #[cfg(not(unix))]
    let placed = std::fs::symlink_metadata(target).map(|entry| entry.file_type().is_file());
    // On Unix the hold ends only after the check, so the held inode cannot be
    // freed and reused by the entry being compared.
    #[cfg(unix)]
    drop(held);
    if placed.unwrap_or(false) {
        return Ok(None);
    }
    let removed = match std::fs::remove_file(target) {
        Ok(()) => "it was removed, so no store is at that path".to_owned(),
        Err(error) => format!("removing it failed: {error}"),
    };
    Ok(Some(format!(
        "the store at {} was not replaced by the staged payload that was checked: the entry \
         renamed into place is another one, and {removed}",
        target.display()
    )))
}

/// Whether the entry at `path` itself, not followed, is the file `held` has
/// open: a regular file on the same device and inode.
#[cfg(unix)]
fn is_held_entry(held: &File, path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let placed = std::fs::symlink_metadata(path)?;
    let held = held.metadata()?;
    Ok(placed.file_type().is_file() && placed.dev() == held.dev() && placed.ino() == held.ino())
}

/// The report of a swap whose renamed entry was not the checked payload: the
/// store was replaced (and the entry removed), the key store was left alone,
/// and nothing was measured.
pub(crate) fn misplaced_report(
    bytes: u64,
    sidecars_removed: Vec<PathBuf>,
    directory_synced: bool,
    failure: String,
) -> SwapReport {
    SwapReport {
        bytes,
        sidecars_removed,
        directory_synced,
        key_replaced: false,
        failed_step: Some(FAILED_STEP_STORE),
        failure: Some(failure),
        table_counts: Vec::new(),
        banks: Vec::new(),
    }
}

#[cfg(all(test, unix))]
#[path = "restore_payload_place_tests.rs"]
mod restore_payload_place_tests;
