// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key file: where it is, how it is created,
//! and whether the running process may read the operating system's store at all.
//!
//! ## Owns
//! - The key-file path resolution
//! - Creating an owner-only key file
//! - Whether this process may touch the OS secret store, and why
//!
//! ## Does not own
//! - Which store the operator chose (see `secret_key_source`)
//! - The OS secret store itself (see `secret_key_store`)
//! - Generating, validating, and wrapping key bytes (see `secret_key`)
//!
//! ## Boundary
//!
//! Changes to where a key file lives, to how it is created, or to when the
//! keystore may be consulted should normally require changes here. Changes to
//! which store is chosen, or to the key bytes, should not.
//!
//! Keep this module focused on the file store and the gate in front of the other.
//!
//! # Why the keystore is gated rather than merely unpreferred
//!
//! Reading the OS secret store is not free on every platform. On macOS a Keychain
//! read can be answered with a password prompt, so a process that will not use the
//! keystore must not ask it at all rather than ask and discard the answer. That is
//! why a recorded file choice bypasses the store, and does not merely deprioritise
//! it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use clio_types::{AmError, ErrorCode};
use zeroize::Zeroizing;

use crate::auth_tokens_lock::ExclusiveHold;
use crate::secret_key::{KEY_FILE_ENV, KEY_FILE_NAME, KEY_FILE_ONLY_ENV, KEY_LEN};
use crate::secret_key_source::{self, KeySource};

/// The key bytes, scrubbed when they drop.
type Key = Zeroizing<[u8; KEY_LEN]>;

/// Resolve the key-file path: `CLIO_KEY_FILE` when set, else `<data dir>/clio.key`.
///
/// A blank or whitespace-only `CLIO_KEY_FILE` counts as unset, matching every
/// other environment override in this crate. The lookup is injected so tests
/// never read the host environment. `None` means no key file is available.
///
/// A data directory that does not resolve to an absolute path yields `None`. The
/// database resolver falls back to a bare `clio.db` when it has no home
/// directory to work from, and a key file beside that would land in whatever
/// directory the process happened to start in — a source tree, a shared folder,
/// or a container layer. A key that follows the process's working directory is
/// not a key store, so the key file is refused instead. An explicit
/// `CLIO_KEY_FILE` is honoured even when relative, because naming a path is the
/// operator's decision rather than a fallback.
#[must_use]
pub fn key_file_path<F>(get: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(explicit) = env_value(get, KEY_FILE_ENV) {
        return Some(PathBuf::from(explicit));
    }
    let data_dir = crate::db_path::default_sqlite_path(get)
        .parent()?
        .to_path_buf();
    data_dir.is_absolute().then(|| data_dir.join(KEY_FILE_NAME))
}

/// Whether this process may read the operating system's secret store.
///
/// A recorded file choice says no, and so does `CLIO_KEY_FILE_ONLY` when a
/// key-file path resolves. Without a path there is nowhere to keep the key, so
/// dropping the only store that could hold it would turn the setting into data
/// loss, and the bypass is refused.
///
/// The lookup is injected so a test can pin both halves of that rule without
/// mutating the process environment, which every parallel test shares.
#[must_use]
pub fn keystore_is_bypassed<F>(get: &F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    let file = key_file_path(get);
    if env_value(get, KEY_FILE_ONLY_ENV).is_some() && file.is_some() {
        return true;
    }
    secret_key_source::read(secret_key_source::marker_path(file.as_deref()).as_deref())
        .ok()
        .flatten()
        .is_some_and(|source| source == KeySource::File)
}

/// The key in the file at `path`, or a new key from `generate` written there
/// when no file exists.
///
/// The first read takes no lock, so a run whose key file exists never writes
/// anything. A run that finds no file, or a file of the wrong length, takes the
/// hold on the key file and reads again. A run creating the key holds it from
/// the create until the bytes are synced, so the read under the hold finds
/// either no file or the whole key: two first runs load one key, never two, and
/// neither fails on the other's file. A file still short under the hold is
/// refused as damaged, and the file is never overwritten.
///
/// # Errors
/// The key file cannot be read or is damaged, the hold cannot be taken, or a
/// new key cannot be written.
pub(crate) fn read_or_create(
    path: &Path,
    read: fn(&Path) -> Result<Option<Key>, AmError>,
    generate: fn() -> Key,
) -> Result<Key, AmError> {
    match read(path) {
        Ok(Some(key)) => return Ok(key),
        Ok(None) => {}
        // A creating run may not have written its bytes yet; judged under the hold.
        Err(err) if err.code == ErrorCode::ConfigCorrupt => {}
        Err(err) => return Err(err),
    }
    let _hold = ExclusiveHold::for_key_record(path)?;
    if let Some(key) = read(path)? {
        return Ok(key);
    }
    let key = generate();
    write_key_file(path, &key)?;
    Ok(key)
}

/// Create a key file with owner-only permissions held from the first byte.
///
/// `create_new` plus the mode in the same `open` call is the shape the generated
/// `.env` already uses: no window exists in which another user can read the key,
/// and a file that appeared since the key was found missing is never clobbered.
/// The write is flushed before returning, so a key that has been reported as
/// created is on disk.
///
/// The directory holding the file is made owner-only before the file is created,
/// whether the directory was created here or already existed. A mode is not
/// enough on its own: a link or a non-directory at that path is refused, and so
/// is a directory that still grants group or other access after the change.
///
/// A relative path with no parent component has no directory of its own, so
/// nothing is created or tightened for it.
///
/// # Errors
/// The directory could not be created or made owner-only, or the file could not
/// be opened or written.
pub fn write_key_file(path: &Path, key: &[u8; KEY_LEN]) -> Result<(), AmError> {
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(path, "create the directory for", &err))?;
        crate::sync_key_gate::ensure_owner_only_dir(parent)?;
    }
    publish_new(path, |file| file.write_all(key), io_error)
}

/// How a key-material writer names a failure: the path, the action
/// ("create", "write", "replace"), and the cause.
pub type IoError = fn(&Path, &str, &std::io::Error) -> AmError;

/// Create `path` owner-only so that its name appears only with its whole content.
///
/// The bytes go to a new file beside `path` and are synced, and only then is that
/// file hard-linked in under `path`. The link fails when `path` exists, so
/// nothing is ever replaced, and a run that dies part-way leaves at most a stray
/// file beside it, never a short file under its name: a short key file is refused
/// as damaged by every later run, a short key-store record names no store, and a
/// short creation record is read back as a wrong creation time. A filesystem
/// without hard links gets the bytes copied into a direct create instead, which
/// has that window. The directory is synced after the link where the platform
/// allows it, so the new name survives a crash as well as the bytes.
///
/// The encryption key file, the sync key file, both key-store records, the
/// sync key's creation record, the dated config backup, and the generated
/// Compose `.env` are all created here; `io_error` words a failure for the file
/// being created.
///
/// # Errors
/// The file beside `path` cannot be created, written or synced, or `path`
/// cannot be created; an existing `path` is reported as `AlreadyExists`.
pub fn publish_new(
    path: &Path,
    put_bytes: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
    io_error: IoError,
) -> Result<(), AmError> {
    let staged = stage(path, put_bytes, io_error)?;
    let published = match fs::hard_link(&staged, path) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => {
            copy_in(&staged, path, io_error)
        }
        linked => linked.map_err(|err| io_error(path, "create", &err)),
    };
    let _ = fs::remove_file(&staged);
    if published.is_ok() {
        sync_parent(path);
    }
    published
}

/// Replace `path` owner-only so that its name holds either its whole old content
/// or its whole new content, never a part of either.
///
/// The bytes go to a new file beside `path` and are synced, and only then is that
/// file renamed over `path`. A run that dies part-way leaves `path` as it was and
/// at most a stray file beside it. The caller holds whatever keeps two writers
/// from replacing `path` at once, because the later rename wins. The sync key
/// archive is extended here.
///
/// # Errors
/// The file beside `path` cannot be created, written or synced, or it cannot be
/// renamed over `path`.
pub fn publish_replace(
    path: &Path,
    put_bytes: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
    io_error: IoError,
) -> Result<(), AmError> {
    let staged = stage(path, put_bytes, io_error)?;
    let replaced = fs::rename(&staged, path).map_err(|err| io_error(path, "replace", &err));
    if replaced.is_ok() {
        sync_parent(path);
    } else {
        let _ = fs::remove_file(&staged);
    }
    replaced
}

/// The synced owner-only file beside `path` that `put_bytes` filled, or no file
/// at all.
fn stage(
    path: &Path,
    put_bytes: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
    io_error: IoError,
) -> Result<PathBuf, AmError> {
    let (staged, mut file) = create_staged(path, io_error)?;
    let written = put_bytes(&mut file).and_then(|()| file.sync_all());
    drop(file);
    match written {
        Ok(()) => Ok(staged),
        Err(err) => {
            let _ = fs::remove_file(&staged);
            Err(io_error(path, "write", &err))
        }
    }
}

/// Sync the directory holding `path`, so a new name in it is durable.
///
/// Best effort: the file is already whole and synced, and some filesystems refuse
/// a directory sync, which must not turn a stored key into a reported failure.
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A new owner-only file beside `path`, named for this process and call so
/// concurrent runs never share one. A name a dead run left behind is skipped.
fn create_staged(path: &Path, io_error: IoError) -> Result<(PathBuf, fs::File), AmError> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    loop {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(
            ".{}.{}.new",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let staged = path.with_file_name(name);
        match open_new_owner_only(&staged) {
            Ok(file) => return Ok((staged, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(io_error(path, "create", &err)),
        }
    }
}

/// The fallback for a filesystem without hard links: a direct create of `path`.
fn copy_in(staged: &Path, path: &Path, io_error: IoError) -> Result<(), AmError> {
    let mut file = open_new_owner_only(path).map_err(|err| io_error(path, "create", &err))?;
    fs::File::open(staged)
        .and_then(|mut bytes| std::io::copy(&mut bytes, &mut file))
        .and_then(|_| file.sync_all())
        .map_err(|err| io_error(path, "write", &err))
}

/// An owner-only file that could not be created or written.
///
/// # Panics
/// Never. The path is rendered, never interpreted.
pub(crate) fn io_error(path: &Path, action: &str, err: &std::io::Error) -> AmError {
    AmError::new(
        ErrorCode::Internal,
        format!(
            "cannot {action} the Clio encryption key file {}: {err}. Clio has not stored a new \
             key; fix the path or its permissions and run again",
            path.display()
        ),
    )
}

#[cfg(unix)]
fn open_new_owner_only(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_new_owner_only(path: &Path) -> std::io::Result<fs::File> {
    crate::link_open::open_entry(fs::OpenOptions::new().write(true).create_new(true), path)
}

/// A trimmed, non-empty environment value.
fn env_value<F>(get: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get(key)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
#[path = "secret_key_file_write_tests.rs"]
mod write_tests;

#[cfg(all(test, unix))]
#[path = "key_material_stop_tests.rs"]
mod stop_tests;
