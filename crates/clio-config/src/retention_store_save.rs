// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for writing the retention profile store file.
//!
//! ## Owns
//! - The atomic, owner-only save of the whole store, written where a link at
//!   the store path points
//! - The read-change-save under the store's writer hold, which changes the
//!   store as it is on disk at the time of the save and refuses a file that no
//!   longer loads
//!
//! ## Does not own
//! - Loading, resolution, and the stored marker conversions (see
//!   `retention_store`)
//! - The writer hold itself (see `auth_tokens_lock`)
//!
//! ## Boundary
//!
//! Changes to how the store file is written should normally require changes
//! here. Changes to what a profile holds should not.
//!
//! Keep this module focused on writing the store file.

use crate::auth_tokens_lock::ExclusiveHold;
use crate::config::write_private_atomic;
use crate::error::{AmError, ErrorCode};
use crate::retention_store::RetentionStore;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a save waits for another save before it refuses.
const SAVE_WAIT: Duration = Duration::from_secs(5);

impl RetentionStore {
    /// Persist the store as pretty JSON, creating parent directories.
    ///
    /// The file is replaced atomically (temp file and rename) and owner-only,
    /// so a crash never leaves a truncated store. A link at `path` is kept: the
    /// file it points at is the one replaced. The version each profile
    /// holds is what is written, so a store assembled by
    /// [`RetentionStore::load`] persists its converted markers on the next
    /// save.
    ///
    /// # Errors
    /// I/O failures creating the parent directory or writing the file.
    ///
    /// # Panics
    /// Panics if the store fails to serialize (it is `Serialize` by construction).
    pub fn save(&self, path: &Path) -> Result<(), AmError> {
        let path = &store_file(path);
        create_parent(path)?;
        let text = serde_json::to_string_pretty(self).expect("retention store serializes");
        write_private_atomic(path, &text).map_err(|e| {
            AmError::new(
                ErrorCode::Internal,
                format!("failed to write retention profiles {}: {e}", path.display()),
            )
        })
    }

    /// Apply `change` to the store as it is on disk now, save the result,
    /// and return it.
    ///
    /// The writer hold on `<path>.lock` covers the read, the change, and the
    /// save, so a change another process saved since this one loaded the
    /// store is kept, and two saves never build on the same read. `change`
    /// runs once on an empty store first, so a change it refuses takes no hold
    /// and creates nothing. A file that no longer loads is refused rather than
    /// replaced by a store that holds only this change; a profile that fails
    /// validation is dropped, as a start-up drops it.
    ///
    /// # Errors
    /// `change` refuses, the hold cannot be taken, the file on disk does not
    /// load, or the save fails. Nothing is written then.
    pub fn update_file(
        path: &Path,
        change: impl Fn(&mut Self) -> Result<(), AmError>,
    ) -> Result<Self, AmError> {
        change(&mut Self::default())?;
        let path = &store_file(path);
        create_parent(path)?;
        let _hold = ExclusiveHold::acquire_for(
            path,
            SAVE_WAIT,
            "retention profiles",
            "Clio run that saves retention profiles",
        )?;
        let mut store = Self::load(path)
            .map_err(|e| {
                AmError::new(
                    e.code,
                    format!(
                        "{}. Clio did not replace {}; fix or remove the file and run again",
                        e.message,
                        path.display()
                    ),
                )
            })?
            .pruned();
        change(&mut store)?;
        store.save(path)?;
        Ok(store)
    }
}

/// The file a save writes: the target of a link at `path`, so a store kept
/// behind a link is updated where it lives and the link stays. A link whose
/// target cannot be resolved is written as the path itself.
fn store_file(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

/// Create the parent directory of `path` when it is missing.
fn create_parent(path: &Path) -> Result<(), AmError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            AmError::new(
                ErrorCode::Internal,
                format!("failed to create {}: {e}", parent.display()),
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "retention_store_save_tests.rs"]
mod retention_store_save_tests;
