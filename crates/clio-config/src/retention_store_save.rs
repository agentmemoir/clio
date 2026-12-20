// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for writing the retention profile store file.
//!
//! ## Owns
//! - The atomic, owner-only save of the whole store
//! - The read-change-save under the store's writer hold, which changes the
//!   store as it is on disk at the time of the save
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
use std::path::Path;
use std::time::Duration;

/// How long a save waits for another save before it refuses.
const SAVE_WAIT: Duration = Duration::from_secs(5);

impl RetentionStore {
    /// Persist the store as pretty JSON, creating parent directories.
    ///
    /// The file is replaced atomically (temp file and rename) and owner-only,
    /// so a crash never leaves a truncated store. The version each profile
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
    /// store is kept, and two saves never build on the same read. The file is
    /// read the way a start-up reads it ([`RetentionStore::load_lossy`]).
    ///
    /// # Errors
    /// The hold cannot be taken, `change` refuses, or the save fails. Nothing
    /// is written then.
    pub fn update_file(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<(), AmError>,
    ) -> Result<Self, AmError> {
        create_parent(path)?;
        let _hold = ExclusiveHold::acquire_for(
            path,
            SAVE_WAIT,
            "retention profiles",
            "Clio run that saves retention profiles",
        )?;
        let mut store = Self::load_lossy(path);
        change(&mut store)?;
        store.save(path)?;
        Ok(store)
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
