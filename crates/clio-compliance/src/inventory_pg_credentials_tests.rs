// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the credential half of the scope-ledger
//! Postgres tests: reading a connection URL's userinfo in memory for a leak
//! check, and the fail-closed gate that turns an unreachable store into a panic
//! unless the operator opted out.
//!
//! ## Owns
//! - `url_userinfo` and `url_password`: the in-memory credential readers
//! - `carries_database_credential`: the row-text credential check
//! - `pg_gate_or_panic`: the pair gate over the store's fail-closed helper
//!
//! ## Does not own
//! - The URL resolution (`inventory_pg_support_tests`)
//! - The skip wording, the opt-out read, and the strict default
//!   (`clio_store::pg_skip`)
//! - The ledger and its rows (`inventory.rs`, `inventory_rows.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the credential readers and their gate.

use clio_types::AmError;

/// The userinfo (`user:password`) a connection URL carries, read in memory and
/// never printed.
#[must_use]
pub(crate) fn url_userinfo(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (userinfo, _host) = after_scheme.rsplit_once('@')?;
    (!userinfo.is_empty()).then(|| userinfo.to_owned())
}

/// The password half of a connection URL's userinfo, read in memory and never printed.
#[must_use]
pub(crate) fn url_password(url: &str) -> Option<String> {
    let userinfo = url_userinfo(url)?;
    userinfo
        .split_once(':')
        .map(|(_, password)| password.to_owned())
}

/// Whether `text` carries the connection URL's credential: the URL itself, its
/// userinfo, or the password in a credential context (`:<password>@`, or after
/// `password=`, `pwd=`, or `PGPASSWORD=`). A bare password word in ordinary
/// text, such as a path that names clio, is not a leak.
#[must_use]
pub(crate) fn carries_database_credential(text: &str, url: &str) -> bool {
    if text.contains(url) {
        return true;
    }
    if let Some(userinfo) = url_userinfo(url)
        && text.contains(&userinfo)
    {
        return true;
    }
    url_password(url).is_some_and(|password| password_in_credential_context(text, &password))
}

/// Whether `password` appears in `text` with a credential marker beside it.
fn password_in_credential_context(text: &str, password: &str) -> bool {
    if password.is_empty() {
        return false;
    }
    let text = text.to_ascii_lowercase();
    let password = password.to_ascii_lowercase();
    if text.contains(&format!(":{password}@")) {
        return true;
    }
    ["password=", "pwd=", "pgpassword="]
        .iter()
        .any(|key| text.contains(&format!("{key}{password}")))
}

/// The fail-closed gate every fixture helper routes through: the pair on
/// success, or a panic unless `CLIO_SKIP_PG_TESTS` opted out, in which case the
/// store's credential-safe skip note prints and this yields `None`.
pub(crate) fn pg_gate_or_panic<T>(suite: &str, pair: Result<T, AmError>) -> Option<T> {
    match pair {
        Ok(value) => Some(value),
        Err(err) => {
            clio_store::pg_skip::unreachable_pg_or_skip(suite, &err);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{carries_database_credential, url_password, url_userinfo};

    /// The credential readers split the userinfo half only, and an address
    /// without one yields nothing to check against.
    #[test]
    fn inventory_pg_url_credential_readers_split_only_the_userinfo() {
        let url = "postgres://user:secret@127.0.0.1:34310/clio?options=x";
        assert_eq!(url_userinfo(url).as_deref(), Some("user:secret"));
        assert_eq!(url_password(url).as_deref(), Some("secret"));
        assert_eq!(url_userinfo("postgres://127.0.0.1:34310/clio"), None);
        assert_eq!(url_password("postgres://127.0.0.1:34310/clio"), None);
    }

    /// A separator inside the password must not truncate the userinfo, so the
    /// leak check still sees the whole secret.
    #[test]
    fn inventory_pg_url_credential_readers_keep_a_separator_in_the_password() {
        let url = "postgres://user:pa/ss?w@127.0.0.1:34310/clio";
        assert_eq!(url_userinfo(url).as_deref(), Some("user:pa/ss?w"));
        assert_eq!(url_password(url).as_deref(), Some("pa/ss?w"));
    }

    /// A real credential in a row text is detected: the connection URL, its
    /// userinfo, the `:<password>@` userinfo form, and the password after a
    /// credential key.
    #[test]
    fn inventory_pg_credential_check_detects_a_real_leak() {
        let url = "postgres://clio:clio@127.0.0.1:34310/clio";
        for text in [
            "connect postgres://clio:clio@127.0.0.1:34310/clio",
            "postgres://clio:clio@127.0.0.1:34310/clio?options=-c%20statement_timeout%3D5s",
            "userinfo clio:clio",
            "postgres://other:clio@127.0.0.1:34310/clio",
            "password=clio",
            "pwd=clio",
            "PGPASSWORD=clio",
        ] {
            assert!(
                carries_database_credential(text, url),
                "missed leak: {text}"
            );
        }
    }

    /// The password word in an ordinary path is not a credential leak.
    #[test]
    fn inventory_pg_credential_check_ignores_the_password_word_in_a_path() {
        let url = "postgres://clio:clio@127.0.0.1:34310/clio";
        for text in [
            "key file /tmp/clio-repro-tmp/inv-pg-fx-123/store/store.db.kms.json",
            "backup archives under /tmp/clio-repro-tmp/inv-pg-fx-123/backups",
        ] {
            assert!(
                !carries_database_credential(text, url),
                "false alarm: {text}"
            );
        }
    }
}
