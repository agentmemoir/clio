// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync key file: where it is, how it is
//! created, how it is read back, and the owner-only sidecar that records when it
//! was created.
//!
//! ## Owns
//! - The sync key file path resolution (`CLIO_SYNC_KEY_FILE`, else beside the
//!   encryption key file)
//! - Creating and reading the raw 32-byte sync key file
//! - The `sync-key-created` sidecar and the owner-only directory it is written
//!   in (the descriptor gate, the no-follow openers, and the directory rule live
//!   in `sync_key_gate`)
//!
//! ## Does not own
//! - Which store holds the sync key (see `sync_key` and `secret_key_source`)
//! - The OS secret store (see `secret_key_store`)
//! - Generating or fingerprinting key bytes (see `sync_key`)
//!
//! ## Boundary
//!
//! Changes to where the sync key file lives, how it is created, or what the
//! sidecar holds should normally require changes here. Changes to the key bytes
//! or to the store choice should not.
//!
//! Keep this module focused on the sync key file and its sidecar.
//!
//! # Why the sidecar is a second file
//!
//! The key file holds raw bytes on purpose, because the keystore and the file
//! store the same bytes and one length check covers both. A header inside the
//! file would change that shared convention. The creation time is the only value
//! that has no derivation, so it lives beside the file, owner-only like the key
//! itself, and its absence is reported as an unknown creation time rather than
//! mistaken for a lost key. Because the sidecar's name comes from the
//! directory rather than from the key file's name, a new key can inherit the
//! previous key's record, so writing a sidecar replaces whatever was there.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use clio_types::{AmError, ErrorCode};
use zeroize::Zeroizing;

use crate::secret_key::KEY_LEN;

/// Environment variable naming an explicit sync-key file path.
pub const SYNC_KEY_FILE_ENV: &str = "CLIO_SYNC_KEY_FILE";

/// Sync-key file name used beside the encryption key file.
pub const SYNC_KEY_FILE_NAME: &str = "clio-sync.key";

/// Sidecar file name carrying the creation time of the sync key file.
pub(crate) const CREATED_NAME: &str = "sync-key-created";

/// Resolve the sync-key file path.
///
/// `CLIO_SYNC_KEY_FILE` wins when set. Otherwise the file sits beside the
/// encryption key file — in the same data directory by default, or in the
/// directory an explicit `CLIO_KEY_FILE` names — so one setting moves both keys
/// and the two can never disagree about where the machine keeps key material.
///
/// A blank or whitespace-only value counts as unset, matching every other
/// environment override in this crate.
#[must_use]
pub fn key_file_path<F>(get: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(explicit) = env_value(get, SYNC_KEY_FILE_ENV) {
        return Some(PathBuf::from(explicit));
    }
    let data_key = crate::secret_key_file::key_file_path(get)?;
    Some(data_key.parent()?.join(SYNC_KEY_FILE_NAME))
}

/// The creation-time sidecar beside the sync-key file.
///
/// Derived from the key file's directory, like the store marker, so the record
/// and the file it describes can never point at two directories.
#[must_use]
pub(crate) fn sidecar_path(key_file: Option<&Path>) -> Option<PathBuf> {
    key_file
        .and_then(Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(CREATED_NAME))
}

/// A validated sync key and the descriptor it was read through.
///
/// The pair travels together so a caller cannot keep the bytes and lose the proof
/// of which file they came from.
pub(crate) type HeldKey = (Zeroizing<[u8; KEY_LEN]>, fs::File);

/// Read and validate the sync key file at `path`, keeping the descriptor.
///
/// The file must be owner-only and hold exactly [`KEY_LEN`] raw bytes. A
/// violation is refused rather than worked around: a key that is short, padded,
/// or readable by another account is not this key, and guessing would lock away
/// everything sealed under the real one.
///
/// The path is opened once, without following a link and without waiting on a
/// FIFO, and the descriptor that open returned is what is judged and read, so the
/// file the refusal approved is the file the bytes came from. The descriptor is
/// returned with the bytes, so a caller that removes the entry afterwards can
/// prove the path still names this object.
///
/// `Ok(None)` means the path holds nothing: a rotation then has no key to archive
/// and no entry to remove, and the answer comes from the one open rather than from
/// a lookup of its own.
///
/// # Errors
/// A link, a file that is not regular, is owned by another user, or grants group
/// or other access ([`ErrorCode::Forbidden`]); the file cannot be opened or read
/// ([`ErrorCode::Internal`]); or its length is wrong
/// ([`ErrorCode::ConfigCorrupt`]).
pub(crate) fn read_key_holding(path: &Path) -> Result<Option<HeldKey>, AmError> {
    let Some(mut file) = open_optional(path)? else {
        return Ok(None);
    };
    let key = read_validated(path, &mut file)?;
    Ok(Some((key, file)))
}

/// Read and validate the sync key file at `path`.
///
/// The same one-open rule as [`read_key_holding`], for a caller that only needs
/// the bytes. A missing file is refused, because a caller that expected a key must
/// not mistake absence for a new key.
///
/// # Errors
/// The same refusals and failures [`read_key_holding`] reports, and the
/// missing-file refusal naming the path.
pub(crate) fn read_key(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>, AmError> {
    match read_key_holding(path)? {
        Some((key, _held)) => Ok(key),
        None => Err(unreadable(path, "the file does not exist")),
    }
}

/// Read a descriptor the gate already judged and check its length.
///
/// The bytes come from the descriptor the refusal approved, never from a second
/// lookup by path, so the file judged is the file read.
///
/// # Errors
/// [`ErrorCode::Internal`] when the read failed, and
/// [`ErrorCode::ConfigCorrupt`] when the bytes are not exactly [`KEY_LEN`].
fn read_validated(path: &Path, file: &mut fs::File) -> Result<Zeroizing<[u8; KEY_LEN]>, AmError> {
    let raw = Zeroizing::new(crate::sync_key_gate::read_bytes(file).map_err(|err| {
        AmError::new(
            ErrorCode::Internal,
            format!(
                "cannot read the Clio sync key file {}: {err}. Clio will not generate a \
                 replacement, because a new key cannot open anything sealed under the old one; \
                 restore access to the file and run again",
                path.display()
            ),
        )
    })?);
    if raw.len() != KEY_LEN {
        return Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            format!(
                "the sync key in {} is {} bytes; expected {KEY_LEN}. Clio will not replace it, \
                 because a new key cannot open anything sealed under the old one; restore the \
                 correct key, or remove the damaged one to start again with everything sealed \
                 under it lost",
                path.display(),
                raw.len()
            ),
        ));
    }
    let mut key = Zeroizing::new([0_u8; KEY_LEN]);
    key.copy_from_slice(&raw);
    Ok(key)
}

/// Create the sync key file, owner-only, under its name only once it is whole.
///
/// [`crate::secret_key_file::publish_new`] writes the key to an owner-only file
/// beside it, syncs it, and links it in, so no other user can read the key, a file
/// that appeared since the existence check is never clobbered, and a run that
/// stops part-way leaves no short key file that every later run would refuse.
///
/// # Errors
/// The directory could not be created, or the file could not be opened or written.
pub(crate) fn write_key(path: &Path, key: &[u8; KEY_LEN]) -> Result<(), AmError> {
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(path, "create the directory for", &err))?;
        crate::sync_key_gate::ensure_owner_only_dir(parent)?;
    }
    crate::secret_key_file::publish_new(path, |file| file.write_all(key), io_error)
}

/// Read the creation-time sidecar beside `key_file`.
///
/// An absent sidecar is a missing creation time, never a missing key: the key
/// is untouched and the caller keeps reporting the store, fingerprint, and key
/// count.
///
/// # Errors
/// The sidecar is a link, is not a regular owner-only file this process can read
/// ([`ErrorCode::Forbidden`]), or exists but cannot be read
/// ([`ErrorCode::Internal`]).
pub(crate) fn read_created(key_file: Option<&Path>) -> Result<Option<String>, AmError> {
    let Some(path) = sidecar_path(key_file) else {
        return Ok(None);
    };
    let Some(mut file) = open_sidecar(&path)? else {
        return Ok(None);
    };
    let raw = crate::sync_key_gate::read_string(&mut file)
        .map_err(|err| sidecar_unreadable(&path, &err.to_string()))?;
    let stamp = raw.trim();
    Ok((!stamp.is_empty()).then(|| stamp.to_owned()))
}

/// Write the creation-time sidecar beside `key_file`, owner-only.
///
/// A key file with no directory has nowhere to put the record, so the creation
/// time is simply unavailable there.
///
/// An existing sidecar is removed first, because it describes a key this call is
/// about to replace. The sidecar name is derived from the key file's directory
/// and not from the key file's name, so one that survives a key's removal — a
/// hand `rm`, a failed delete, a restore that carried the key alone, a key file
/// moved inside the same directory — would otherwise be read back as the new
/// key's creation time. A stale creation time is worse than an absent one,
/// because it is what a retention decision would be made on. The record is then
/// published new through [`crate::secret_key_file::publish_new`], so its mode is
/// owner-only from its first byte, whatever occupied the path is never clobbered
/// in place, and a run that stops part-way leaves no record rather than a partial
/// stamp read back as the creation time.
///
/// # Errors
/// The filesystem refused the removal or the write.
pub(crate) fn write_created(key_file: Option<&Path>, stamp: &str) -> Result<(), AmError> {
    let Some(path) = sidecar_path(key_file) else {
        return Ok(());
    };
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| io_error(&path, "create the directory for", &err))?;
        crate::sync_key_gate::ensure_owner_only_dir(parent)?;
    }
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(AmError::new(
                ErrorCode::Internal,
                format!(
                    "cannot remove the stale Clio sync key creation record {}: {err}",
                    path.display()
                ),
            ));
        }
    }
    crate::secret_key_file::publish_new(
        &path,
        |file| {
            file.write_all(stamp.as_bytes())
                .and_then(|()| file.write_all(b"\n"))
        },
        io_error,
    )
}

/// Open `path` for reading once, judged on the descriptor that open returned.
///
/// The gate in [`crate::sync_key_gate`] does the open without following a link or
/// waiting on a FIFO, and refuses a descriptor that is not a regular owner-only
/// file this process owns. `Ok(None)` means the path holds nothing, so no caller
/// needs an existence check that a second lookup could disagree with. Nothing here
/// asks the path again, so the file the refusal approved is the file the caller
/// reads from.
///
/// # Errors
/// [`ErrorCode::Forbidden`] for a link or a refused descriptor, and the
/// missing-or-unreadable refusal naming the path when the open failed.
pub(crate) fn open_optional(path: &Path) -> Result<Option<fs::File>, AmError> {
    crate::sync_key_gate::open_read_no_follow(path, "sync key file", |err| {
        unreadable(path, &err.to_string())
    })
}

/// The sidecar's subject in every refusal and failure.
///
/// The gate writes the subject before the path and the reason, so this wording
/// makes the whole message read as a sentence about the creation record.
const SIDECAR_SUBJECT: &str = "cannot read the Clio sync key creation record";

/// Open the creation-time sidecar once, judged on the descriptor that open returned.
///
/// The same one-open rule as [`open_optional`], with the sidecar as the subject: a
/// link at the record's name, a directory occupying it, or a file another account
/// can read is refused with a message that names the record rather than the key
/// file. `Ok(None)` means the sidecar is absent, which is an unknown creation time.
///
/// # Errors
/// [`ErrorCode::Forbidden`] for a link or a refused descriptor, and the
/// missing-or-unreadable refusal naming the sidecar when the open failed.
fn open_sidecar(path: &Path) -> Result<Option<fs::File>, AmError> {
    crate::sync_key_gate::open_read_no_follow(path, SIDECAR_SUBJECT, |err| {
        sidecar_unreadable(path, &err.to_string())
    })
}

/// A creation record that could not be read, naming the sidecar and the reason.
fn sidecar_unreadable(path: &Path, reason: &str) -> AmError {
    AmError::new(
        ErrorCode::Internal,
        format!("{SIDECAR_SUBJECT} {}: {reason}", path.display()),
    )
}

/// A sync-key file that could not be opened, naming the path and the reason.
fn unreadable(path: &Path, reason: &str) -> AmError {
    AmError::new(
        ErrorCode::Internal,
        format!(
            "cannot read the Clio sync key file {}: {reason}. Clio will not generate a \
             replacement, because a new key cannot open anything sealed under the old one; \
             restore access to the file and run again",
            path.display()
        ),
    )
}

/// A sync-key file that could not be created or written.
fn io_error(path: &Path, action: &str, err: &std::io::Error) -> AmError {
    AmError::new(
        ErrorCode::Internal,
        format!(
            "cannot {action} the Clio sync key material {}: {err}. Clio has not stored a new key; \
             fix the path or its permissions and run again",
            path.display()
        ),
    )
}

#[cfg(unix)]
pub(crate) fn open_new_owner_only(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_new_owner_only(path: &Path) -> std::io::Result<fs::File> {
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
#[path = "sync_key_file_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sync_key_file_identity_tests.rs"]
mod identity_tests;
