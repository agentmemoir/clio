// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for retiring a superseded sync key: removing it
//! from the archive, which is the one way a node stops opening content sealed
//! under it.
//!
//! ## Owns
//! - [`retire`]: the refusal of the current key and of an unknown fingerprint,
//!   and the archive rewrite without the retired key
//!
//! ## Does not own
//! - The archive file's format, path, and owner-only rule (see
//!   `sync_key_rotation`)
//! - Generating or rotating the current key (see `sync_key`)
//!
//! ## Boundary
//!
//! Changes to how a superseded key is revoked should normally require changes
//! here. Changes to how it is archived should not.
//!
//! Keep this module focused on retiring superseded keys.

use std::io::Write;
use std::path::Path;

use clio_types::{AmError, ErrorCode};

use crate::auth_tokens_lock::ExclusiveHold;
use crate::sync_key_file as file_store;
use crate::sync_key_rotation as rotation;

/// Retire one superseded sync key: drop it from the archive, so content sealed
/// under it no longer opens on this node.
///
/// Rotation alone is not revocation: a superseded key stays in the archive and
/// keeps opening content, so a leaked key is revoked only by retiring it on
/// every node that holds it. The current key is refused; supersede it with
/// [`generate`](crate::sync_key::generate) first.
///
/// # Errors
/// `fingerprint` names the current key ([`ErrorCode::Forbidden`]) or no
/// archived key ([`ErrorCode::NotFound`]), the current key cannot be read, or
/// the archive cannot be read or replaced.
pub fn retire<F>(get: &F, fingerprint: &str) -> Result<(), AmError>
where
    F: Fn(&str) -> Option<String>,
{
    let fingerprint = fingerprint.trim();
    let file = file_store::key_file_path(get);
    let marker = crate::sync_key::marker_destination(get)?;
    // The same hold `generate` takes, so a rotation cannot archive a key while
    // the archive is being rewritten without it.
    let _hold = ExclusiveHold::for_key_record(&marker)?;
    if crate::sync_key::load(get)?
        .is_some_and(|key| key.fingerprint().eq_ignore_ascii_case(fingerprint))
    {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!(
                "sync key {fingerprint} is the current key, so it was not retired; run \
                 `clio sync keygen` to supersede it, then retire it"
            ),
        ));
    }
    retire_entry(file.as_deref(), fingerprint)
}

/// Drop every archived key whose fingerprint is `fingerprint`, so content
/// sealed under it no longer opens on this node. The archive is replaced whole,
/// like an append; the caller holds the key record and has refused the current
/// key.
///
/// # Errors
/// No archived key has that fingerprint ([`ErrorCode::NotFound`]), or the
/// archive cannot be read or replaced, on the rules the rotation reports.
fn retire_entry(key_file: Option<&Path>, fingerprint: &str) -> Result<(), AmError> {
    let mut kept = Vec::new();
    let mut retired = false;
    for entry in rotation::read_stored_entries(key_file)? {
        let plain = rotation::opened_key(&entry.key_b64)?;
        if crate::sync_key_value::fingerprint_of_base64(&plain)?.eq_ignore_ascii_case(fingerprint) {
            retired = true;
        } else {
            kept.push(rotation::archive_line(&entry));
        }
    }
    let (true, Some(path)) = (retired, rotation::archive_path(key_file)) else {
        return Err(AmError::new(
            ErrorCode::NotFound,
            format!(
                "no archived sync key has fingerprint {fingerprint}; `clio sync key status` lists \
                 the archived keys"
            ),
        ));
    };
    crate::secret_key_file::publish_replace(
        &path,
        |file| kept.iter().try_for_each(|line| file.write_all(line)),
        rotation::archive_io_error,
    )
}

#[cfg(test)]
#[path = "sync_key_retire_tests.rs"]
mod tests;
