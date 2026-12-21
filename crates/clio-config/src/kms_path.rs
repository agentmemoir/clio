// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for resolving the local dev-KMS key-store path
//! for one database target.
//!
//! ## Owns
//! - The `CLIO_KMS_FILE` override and the SQLite-sibling / Postgres
//!   per-database fallback shapes
//! - Treating `sqlite::memory:` as "no persistence" (process-local keys)
//! - Refusing a Postgres fallback that has no absolute data directory, or that
//!   would silently leave an earlier shared key store behind
//!
//! ## Does not own
//! - Reading or writing the key store (see `clio-store`'s `local_kms_db`)
//! - Database-target resolution (see `db_path`)
//!
//! ## Boundary
//!
//! Changes to where the local dev KMS persists keys should normally require
//! changes here. Changes to database resolution or key encoding should not.
//!
//! Keep this module focused on local dev-KMS path resolution.

use crate::db_path::{default_sqlite_path, env_value, infer_backend};
use clio_types::{AmError, ErrorCode};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::PathBuf;

/// File name of the key store every Postgres database shared before key
/// stores were split per database.
///
/// The name is historical: the store holds a SQLite database (a non-SQLite
/// file at this name is refused, not migrated).
pub const KMS_FILE_NAME: &str = "clio.kms.json";

/// Environment variable naming an explicit local dev-KMS key-store path.
pub const KMS_FILE_ENV: &str = "CLIO_KMS_FILE";

/// Suffix appended to a SQLite database path to name its sibling key store.
pub const KMS_SIBLING_SUFFIX: &str = ".kms.json";

/// Resolve the local dev-KMS key-store path for a database target.
///
/// `Ok(None)` means the target is `sqlite::memory:` (or empty): the database
/// itself dies with the process, so process-local keys are already correct and
/// no file is written. Otherwise the precedence is: `CLIO_KMS_FILE` > SQLite
/// sibling (`<db>.kms.json`) > Postgres per-database file
/// (`<data-dir>/clio.pg-<digest>.kms.json`).
///
/// A Postgres database has no file of its own to sit beside, so its key store
/// is named by a digest of the host, port, and database name. Two databases
/// never share one store: a restore of one database replaces only its own
/// keys. The user name and password are not part of the digest.
///
/// The lookup is injected so tests never read the host environment.
///
/// # Errors
/// `ConfigCorrupt` when a Postgres target has no `CLIO_KMS_FILE` and no
/// absolute data directory: a key store that follows the working directory
/// lets an erasure run in one directory leave the key readable in another.
/// `ConfigCorrupt` also when the per-database store does not exist yet but the
/// shared store of an earlier version does: its keys must not be silently left
/// behind, so the operator points `CLIO_KMS_FILE` at it.
pub fn resolve_kms_path<F>(get: &F, database_url: &str) -> Result<Option<PathBuf>, AmError>
where
    F: Fn(&str) -> Option<String>,
{
    let url = database_url.trim();
    if url.is_empty() || url == "sqlite::memory:" {
        return Ok(None);
    }
    if let Some(explicit) = env_value(get, KMS_FILE_ENV) {
        return Ok(Some(PathBuf::from(explicit)));
    }
    if infer_backend(url) == "sqlite" {
        return Ok(Some(PathBuf::from(format!("{url}{KMS_SIBLING_SUFFIX}"))));
    }
    let data_dir = default_sqlite_path(get)
        .parent()
        .map(std::path::Path::to_path_buf)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| {
            AmError::new(
                ErrorCode::ConfigCorrupt,
                format!(
                    "no key-store path could be resolved for a Postgres database: the data \
                     directory is not an absolute path; set {KMS_FILE_ENV}, or CLIO_DATA_DIR to \
                     an absolute path, and run again"
                ),
            )
        })?;
    let own = data_dir.join(format!(
        "clio.pg-{}{KMS_SIBLING_SUFFIX}",
        postgres_store_id(url)
    ));
    let shared = data_dir.join(KMS_FILE_NAME);
    if !own.exists() && shared.exists() {
        return Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            format!(
                "each Postgres database now has its own key store ({}), but a key store shared by \
                 every Postgres database exists at {}; set {KMS_FILE_ENV} to that path to keep \
                 using its keys, and run again",
                own.display(),
                shared.display()
            ),
        ));
    }
    Ok(Some(own))
}

/// A credential-free id for one Postgres database: 32 hex digits of the
/// SHA-256 of `<host>:<port>/<database>`.
///
/// The query and fragment are dropped, everything up to the last `@` (the
/// user name and password) is dropped, the host is lowercased, and a missing
/// port reads as 5432, so two spellings of one address name one store.
fn postgres_store_id(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or_default();
    let after_scheme = without_query
        .split_once("://")
        .map_or(without_query, |(_, rest)| rest);
    let after_userinfo = after_scheme
        .rsplit_once('@')
        .map_or(after_scheme, |(_, rest)| rest);
    let (authority, database) = after_userinfo
        .split_once('/')
        .unwrap_or((after_userinfo, ""));
    let authority = authority.to_ascii_lowercase();
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    let identity = if has_port {
        format!("{authority}/{database}")
    } else {
        format!("{authority}:5432/{database}")
    };
    let digest = Sha256::digest(identity.as_bytes());
    digest[..16].iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

#[cfg(test)]
#[path = "kms_path_tests.rs"]
mod tests;
