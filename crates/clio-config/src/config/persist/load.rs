// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading a deployment overlay file and opening
//! the values it stores sealed.
//!
//! ## Owns
//! - Reading flat or nested JSON into an overlay, with missing files empty
//! - The seal gate: an envelope opens at the paths the save would seal, and an
//!   unsealed string at a sealed path is refused
//! - The overwrite guard that reads the file once, holds it open, refuses a
//!   file that no longer loads, and refuses to replace a different entry or a
//!   symbolic link at the path
//! - The writer hold on the deployment file, taken before the read and kept
//!   until the save replaces the file
//!
//! ## Does not own
//! - Sealing values on the way out (see `save`)
//! - Where the file lives (see `path`)
//! - The envelope format and sealed-path list (see `crate::secret_seal`)
//!
//! ## Boundary
//!
//! Changes to how the overlay is read or how the gate refuses belong here.
//! Changes to the save side should not require changes here.
//!
//! Keep this module focused on loading and opening the deployment overlay.

use crate::auth_tokens_lock::ExclusiveHold;
use crate::config::merge::{Overlay, flatten_object};
use crate::error::{AmError, ErrorCode};
use crate::secret_seal;
use serde_json::Value;
use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

/// How long a deployment-file save waits for another save before it refuses.
const SAVE_WAIT: Duration = Duration::from_secs(5);

/// Load a flat `{ "dot.path": value, ... }` or nested JSON object into an overlay.
///
/// Missing files yield an empty overlay (not an error). An envelope is opened at
/// a path where the save would have sealed it, so the overlay a caller receives
/// holds plaintext and the rest of the runtime needs no knowledge of the
/// envelope. An unsealed string at a sealed path is refused: the file was
/// hand-edited or written by something other than the save path, and reading it
/// would accept a plaintext secret. Values at ordinary paths come back unchanged,
/// which is what keeps plain config plain.
///
/// # Errors
/// I/O or JSON parse failures, an unsealed value at a sealed path, or a sealed
/// value that cannot be opened.
pub fn load_overlay_file(path: &Path) -> Result<Overlay, AmError> {
    load_overlay_inner(path).inspect_err(|err| {
        crate::log::warn(
            "deployment overlay not loaded",
            &[
                ("path", &path.to_string_lossy()),
                ("error", err.message.as_str()),
            ],
        );
    })
}

/// Take the writer hold on the deployment file at `path`.
///
/// Every deployment-file save takes this hold before it reads the file and
/// keeps it until its rename, so two saves never build on the same read. The
/// hold is an advisory lock on `<path>.lock` beside the file. The parent
/// directory is created first, so the lock file has a place.
///
/// # Errors
/// The parent directory or the lock file cannot be created, or another save
/// keeps the hold for longer than the wait.
pub fn lock_deployment_file(path: &Path) -> Result<ExclusiveHold, AmError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            AmError::new(
                ErrorCode::Internal,
                format!("failed to create {}: {e}", parent.display()),
            )
        })?;
    }
    ExclusiveHold::acquire_for(
        path,
        SAVE_WAIT,
        "deployment config",
        "Clio run that saves the deployment config",
    )
}

/// Refuse to overwrite a deployment file that no longer loads, so a refused
/// legacy file is never silently replaced by an in-memory overlay that
/// contains only the newest set. Setup backs the file up before replacing it,
/// so it keeps calling `save_overlay_file` under its own hold; this gate is
/// only for `config_set`, which has no backup.
///
/// The writer hold is taken before the read and kept in the returned guard,
/// so another save cannot replace the file between this read and the rename.
/// The file is opened once and judged from the bytes read through that open
/// handle. The handle stays in the returned guard, so the save that follows
/// can refuse to replace a path that no longer names the file that was
/// judged.
///
/// # Errors
/// The writer hold cannot be taken, or the existing file cannot be loaded
/// (unsealed secret, bad JSON, unreadable).
pub(crate) fn check_overwritable(path: &Path) -> Result<CheckedOverwrite, AmError> {
    let hold = lock_deployment_file(path)?;
    // Only regular files carry prior settings to protect; a directory path
    // falls through to the save, which already fails it as `Internal`.
    if !path.is_file() {
        return Ok(CheckedOverwrite {
            _hold: hold,
            _file: None,
            identity: None,
            on_disk: Overlay::new(),
        });
    }
    let mut file = fs::File::open(path).map_err(|e| read_failure(path, &e))?;
    let meta = file.metadata().map_err(|e| read_failure(path, &e))?;
    let text = read_text(&mut file, path)?;
    let on_disk = parse_overlay(&text, path)?;
    Ok(CheckedOverwrite {
        _hold: hold,
        _file: Some(file),
        identity: Some(FileIdentity::from_metadata(&meta)),
        on_disk,
    })
}

/// A deployment file that passed the overwrite check.
///
/// The open handle keeps the judged file alive. `ensure_unchanged` compares
/// the path with that file just before a rename replaces it.
pub(crate) struct CheckedOverwrite {
    /// Keeps other deployment-file saves out until this guard drops, after
    /// the rename.
    _hold: ExclusiveHold,
    /// Keeps the judged file open for the life of the guard.
    _file: Option<fs::File>,
    /// `None` means no file sat at the path when the check ran.
    identity: Option<FileIdentity>,
    /// The overlay the judged file holds, sealed values opened; empty when no
    /// file sat at the path.
    on_disk: Overlay,
}

impl CheckedOverwrite {
    /// Take the overlay the judged file holds, so a save can change one path
    /// in the file as it is now rather than in an older copy.
    pub(crate) fn take_on_disk(&mut self) -> Overlay {
        std::mem::take(&mut self.on_disk)
    }

    /// Refuse when the path no longer names the file this check judged.
    ///
    /// The check looks at the entry itself, not what it points at, because the
    /// rename replaces the entry. A symbolic link at the path is refused: the
    /// loader follows it but the rename would replace the link entry, so the
    /// two steps would judge different objects.
    ///
    /// # Errors
    /// The entry is a symbolic link, the path is gone, is no longer a regular
    /// file, names a different file, or gained a regular file after an absent
    /// check.
    pub(crate) fn ensure_unchanged(&self, path: &Path) -> Result<(), AmError> {
        let entry = fs::symlink_metadata(path).ok();
        if entry
            .as_ref()
            .is_some_and(|meta| meta.file_type().is_symlink())
        {
            return Err(symlink_failure(path));
        }
        match self.identity {
            None => {
                if entry.is_some_and(|meta| meta.is_file()) {
                    return Err(changed_failure(path));
                }
            }
            Some(expected) => {
                let same = entry.is_some_and(|meta| meta.is_file() && expected.matches(&meta));
                if !same {
                    return Err(changed_failure(path));
                }
            }
        }
        Ok(())
    }
}

/// The identity of one file, so a later stat can tell the same file apart from
/// a different entry at the same path.
#[derive(Debug, Clone, Copy)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    len: u64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl FileIdentity {
    #[cfg(unix)]
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    /// Other platforms have no inode number in stable Rust, so the file is
    /// told apart by its size and its write and creation times. A file
    /// renamed into the path keeps its own creation time, so it differs.
    #[cfg(not(unix))]
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        }
    }

    #[cfg(unix)]
    fn matches(self, meta: &fs::Metadata) -> bool {
        self.dev == meta.dev() && self.ino == meta.ino()
    }

    #[cfg(not(unix))]
    fn matches(self, meta: &fs::Metadata) -> bool {
        let now = Self::from_metadata(meta);
        self.len == now.len && self.modified == now.modified && self.created == now.created
    }
}

/// The refusal for a deployment path that is a symbolic link.
fn symlink_failure(path: &Path) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "deployment config {} is a symbolic link, and Clio will not replace a link entry. \
             Replace the link with the real file and run the command again",
            path.display()
        ),
    )
}

/// The refusal for a deployment file that changed after it was checked.
fn changed_failure(path: &Path) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "deployment config {} changed while Clio checked it, so Clio refused to replace it \
             and wrote nothing. Run the command again",
            path.display()
        ),
    )
}

fn load_overlay_inner(path: &Path) -> Result<Overlay, AmError> {
    if !path.exists() {
        return Ok(Overlay::new());
    }
    let mut file = fs::File::open(path).map_err(|e| read_failure(path, &e))?;
    let text = read_text(&mut file, path)?;
    parse_overlay(&text, path)
}

/// Read the whole file through `source`.
fn read_text(mut source: impl Read, path: &Path) -> Result<String, AmError> {
    let mut text = String::new();
    source
        .read_to_string(&mut text)
        .map_err(|e| read_failure(path, &e))?;
    Ok(text)
}

fn read_failure(path: &Path, error: &std::io::Error) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "failed to read deployment config {}: {error}",
            path.display()
        ),
    )
}

/// Parse and open the text of one deployment file. Shared by the plain load
/// and the overwrite check, so both judge the same bytes.
fn parse_overlay(text: &str, path: &Path) -> Result<Overlay, AmError> {
    let value: Value = serde_json::from_str(text).map_err(|e| {
        AmError::new(
            ErrorCode::ConfigCorrupt,
            format!("deployment config parse error: {e}"),
        )
    })?;
    let mut out = Overlay::new();
    match value {
        // Always flatten: a file may mix dotted keys with nested objects, and
        // the sealed gate runs on the flattened dot-paths, so nesting hides
        // nothing. Follows the file-overlay pattern in `super` (`load_file_json`).
        Value::Object(map) => flatten_object("", &map, &mut out),
        _ => {
            return Err(AmError::new(
                ErrorCode::ConfigCorrupt,
                "deployment config root must be a JSON object",
            ));
        }
    }
    open_sealed(&mut out, path)?;
    Ok(out)
}

/// Open every sealed value in a freshly loaded overlay, and refuse an
/// unsealed string at a sealed path.
///
/// Two rules, one gate, and the opening half is the mirror of the save's sealing
/// half: an envelope is opened only at a path the save would have sealed it at,
/// judged on the plaintext it holds. A value the save sealed because of what it
/// carries — a URL with userinfo credentials — therefore comes back readable at
/// the path it was written to, and an envelope that does not belong at its path
/// stays the opaque text it is on disk, so nothing hands a reader a secret the
/// display mask would not cover. A stored string that is not an envelope is
/// refused when [`secret_seal::is_sealed_path`] names its path, and otherwise
/// left alone as plain config. A failure names the file and the dot-path, and
/// never the value: a half-opened overlay would hand a consumer a sealed string
/// where it expects a secret, and the caller has to stop rather than continue
/// with that.
fn open_sealed(overlay: &mut Overlay, path: &Path) -> Result<(), AmError> {
    let paths: Vec<String> = overlay.keys().cloned().collect();
    for key in paths {
        let Some(stored) = overlay.get(&key).and_then(Value::as_str) else {
            continue;
        };
        if !secret_seal::is_sealed(stored) {
            if !secret_seal::is_sealed_path(&key) {
                continue;
            }
            return Err(unsealed_failure(&key, path));
        }
        // At a path Clio does not seal, text that only looks like an envelope is
        // text a save wrote as plain: nothing is opened and the file is not
        // refused, so one such value cannot cost the whole overlay.
        let mut opened = match secret_seal::open(stored) {
            Ok(opened) => opened,
            Err(_) if !secret_seal::is_sealed_path(&key) => continue,
            Err(err) => return Err(open_failure(&key, path, &err)),
        };
        // The mirror of the save's sealing rule, judged on the opened plaintext:
        // an envelope the save would not have written at this path belongs to
        // another one, so it stays the opaque text on disk rather than becoming
        // plaintext no display mask covers.
        if !secret_seal::must_seal(&key, &opened) {
            continue;
        }
        overlay.insert(key, Value::String(std::mem::take(&mut *opened)));
    }
    Ok(())
}

/// The refusal for an envelope at a sealed path that cannot be opened.
///
/// It names the file and the dot-path, never the value, and points at re-sealing
/// through the tooling rather than at a hand edit of the file.
fn open_failure(key: &str, path: &Path, err: &AmError) -> AmError {
    AmError::new(
        err.code,
        format!(
            "deployment config {}: cannot read the sealed value at `{key}`: {}. Clio did not \
             rewrite the file; restore the Clio encryption key this value was sealed under, or \
             set the value again through the tooling so the next save seals it",
            path.display(),
            err.message
        ),
    )
}

/// The refusal for an unsealed value at a path Clio stores sealed.
///
/// The message names the file and the dot-path, echoes nothing about the
/// value, and points at re-sealing through the existing save path — never at
/// editing the file's plaintext by hand, which would leave the secret readable
/// on disk.
fn unsealed_failure(key: &str, path: &Path) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "deployment config {}: the value at `{key}` is not sealed, and `{key}` is a path Clio \
                 stores sealed. Clio refused the file rather than read a plaintext secret. Set the \
                 value again through the tooling (`clio setup`, or `clio config set {key} --scope \
                 deployment`) so the save seals it",
            path.display(),
        ),
    )
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod load_tests;
