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

use crate::db_path::{default_sqlite_path, env_value};
use clio_types::{AmError, ErrorCode};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;
use tokio_postgres::config::Host;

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
/// no file is written. Otherwise the precedence is: `CLIO_KMS_FILE` > the
/// sibling of a SQLite target (`<db>.kms.json`) > the per-database file of a
/// Postgres target (`<data-dir>/clio.pg-<digest>.kms.json`). `backend` is the
/// resolved backend, not one read again from the address: a Postgres address in
/// key/value form has no scheme, and its key store must not sit beside it in the
/// working directory, under a name that holds its password.
///
/// A Postgres database has no file of its own to sit beside, so its key store
/// is named by a digest of the host, port, and database name the driver reads
/// from the address. By default two databases therefore use two stores.
/// `CLIO_KMS_FILE` can name one file for several databases, and a restore of one
/// of them then replaces that whole file. The password is not part of the digest.
/// A host reached under two names (a name and its address) names two stores;
/// `CLIO_KMS_FILE` keeps one store for both. An erasure through the store that
/// never sealed a subject refuses instead of reporting a shred.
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
pub fn resolve_kms_path<F>(
    get: &F,
    backend: &str,
    database_url: &str,
) -> Result<Option<PathBuf>, AmError>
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
    if backend != "postgres" {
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
/// SHA-256 of its hosts, host addresses, ports, and database name.
///
/// The driver's own parser reads the address, so the id names the database a
/// connection reaches: a percent-escape is decoded, a query `host`, `port`,
/// `dbname`, or `user` wins over the URL's own parts, and an address with no
/// database names the database of its user, as the server does. A host name is
/// lowercased. The password never reaches the id. An address the driver cannot
/// read is hashed as written: no connection can be opened with it.
fn postgres_store_id(url: &str) -> String {
    let identity = tokio_postgres::Config::from_str(url).map_or_else(
        |_| url.to_owned(),
        |config| {
            let hosts: Vec<String> = config
                .get_hosts()
                .iter()
                .map(|host| match host {
                    Host::Tcp(name) => name.to_ascii_lowercase(),
                    #[cfg(unix)]
                    Host::Unix(path) => path.display().to_string(),
                })
                .collect();
            let ports = match config.get_ports() {
                [] => vec![DEFAULT_POSTGRES_PORT],
                ports => ports.to_vec(),
            };
            let database = config
                .get_dbname()
                .or_else(|| config.get_user())
                .unwrap_or_default();
            format!("{hosts:?}{:?}{ports:?}/{database}", config.get_hostaddrs())
        },
    );
    let digest = Sha256::digest(identity.as_bytes());
    digest[..16].iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

/// The port the server listens on when an address names none.
const DEFAULT_POSTGRES_PORT: u16 = 5432;

#[cfg(test)]
#[path = "kms_path_tests.rs"]
mod tests;
