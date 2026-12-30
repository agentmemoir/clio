// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for resolving the shared Postgres test URL: the
//! canonical Compose database, and the one environment variable that overrides
//! it.
//!
//! ## Owns
//! - `DEFAULT_DATABASE_URL` and the absent-value → default mapping
//! - The `search_path` a test URL carries, `TEST_SCHEMA`, and the URL the
//!   tests of this and the other crates open
//!
//! ## Does not own
//! - The variable's name and how it is read (`clio_config`'s `db_url_env`)
//! - Backend selection or store bootstrap (`bootstrap` / `postgres`)
//! - Test serialization against that database (`pg_lock`)
//!
//! ## Boundary
//!
//! Changes to the canonical test database name should normally require changes
//! here (and in the Makefile, `.env.example`, and the coverage playbook).
//! Changes to lock mechanics or store behavior should not require changes here.
//!
//! Keep this module focused on shared-test-database URL resolution.

/// Canonical local Compose DB (matches `.env.example` / `POSTGRES_DB`).
pub(crate) const DEFAULT_DATABASE_URL: &str = "postgres://clio:clio@127.0.0.1:34310/clio";

/// Resolve an already-read database URL, falling back to
/// [`DEFAULT_DATABASE_URL`] when it is absent.
///
/// The read happens in [`clio_config::db_url_env`], so this half only decides
/// what a missing value becomes. It is the same substitution every shared-Postgres
/// test makes, which is why the parameter stays a `Result` rather than becoming
/// a second env lookup.
#[must_use]
pub(crate) fn postgres_url_or_default(var: Result<String, std::env::VarError>) -> String {
    var.unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_owned())
}

/// The schema the tests use on the shared database: one for this crate's own
/// tests, one for the tests of the other crates. `public` outlives every build
/// that runs there, so it can hold a trigger or a column that the build under
/// test does not know.
#[cfg(any(test, feature = "test-support"))]
pub(crate) const TEST_SCHEMA: &str = if cfg!(test) {
    "clio_store_tests"
} else {
    "clio_tests"
};

/// Put `schema` ahead of `public`, which holds the shared `vector` extension, on
/// the connection's `search_path`.
pub(crate) fn with_search_path(url: &str, schema: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}options=-csearch_path%3D{schema}%2Cpublic")
}

/// Resolve the shared test database URL from the process environment, scoped
/// to the test schema. A test that opens it holds [`crate::lock_pg_test`]
/// first, which creates the schema.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn postgres_url_from_env() -> String {
    let url = postgres_url_or_default(clio_config::db_url_env::database_url_from_process_env());
    with_search_path(&url, TEST_SCHEMA)
}

/// Build the read-only connection URL used to check required bootstrap writes.
#[cfg(test)]
pub(crate) fn postgres_read_only_url(url: &str) -> String {
    const OPTIONS: &str = "%20-c%20default_transaction_read_only%3Don";
    let (base, query) = url
        .split_once('?')
        .map_or((url, None), |(base, query)| (base, Some(query)));
    let mut pairs = query.map_or_else(Vec::new, |query| {
        query.split('&').map(str::to_owned).collect()
    });
    // The driver takes the last `options` pair.
    if let Some(options) = pairs.iter_mut().rev().find(|pair| {
        pair.split_once('=')
            .is_some_and(|(key, _)| key == "options")
    }) {
        options.push_str(OPTIONS);
    } else {
        pairs.push(format!("options={}", &OPTIONS[3..]));
    }
    format!("{base}?{}", pairs.join("&"))
}

/// Point a test database URL at a different database on the same server,
/// keeping any `?options` suffix.
#[cfg(test)]
pub(crate) fn with_database(base: &str, name: &str) -> String {
    let (path, query) = base
        .split_once('?')
        .map_or((base, None), |(p, q)| (p, Some(q)));
    let server = path.rsplit_once('/').map_or(path, |(s, _)| s);
    match query {
        Some(q) => format!("{server}/{name}?{q}"),
        None => format!("{server}/{name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clio_config::db_url_env::{
        DATABASE_URL_ENV, database_url_from, database_url_from_process_env,
    };

    #[test]
    fn a_read_value_is_used_as_is() {
        assert_eq!(
            postgres_url_or_default(Ok("postgres://u:p@host:5432/am".to_owned())),
            "postgres://u:p@host:5432/am"
        );
    }

    #[test]
    fn an_absent_value_falls_back_to_the_compose_database() {
        assert_eq!(
            postgres_url_or_default(Err(std::env::VarError::NotPresent)),
            DEFAULT_DATABASE_URL
        );
        assert_eq!(
            postgres_url_or_default(Err(std::env::VarError::NotUnicode(
                std::ffi::OsString::from("postgres://\u{fffd}/am")
            ))),
            DEFAULT_DATABASE_URL,
            "a value the OS could not hand over as text is absent, not a URL"
        );
    }

    /// The store's own env read and the config crate's owner must name the same
    /// variable. Both sides read the same host environment, so this holds
    /// whatever the host exports; it pins the name, not the value.
    #[test]
    fn the_store_reads_the_variable_the_config_crate_owns() {
        let from_store = database_url_from_process_env();
        let from_owner = database_url_from(&|key: &str| std::env::var(key).ok());
        match (&from_store, &from_owner) {
            (Ok(store), Some(owner)) => assert_eq!(store, owner, "two different names were read"),
            (Err(_), None) => {}
            _ => panic!("the store and the config crate read different variables"),
        }
        assert!(DATABASE_URL_ENV.starts_with("CLIO_"));
    }

    /// The helper a shared-Postgres test opens the database with, resolved the
    /// same way as a direct read of the owned name. Both sides read the same
    /// host environment, so this holds on every machine; it pins the name, not
    /// the value.
    #[test]
    fn the_test_helper_agrees_with_a_direct_read_of_the_owned_name() {
        let direct = postgres_url_or_default(std::env::var(DATABASE_URL_ENV));
        assert_eq!(
            postgres_url_from_env(),
            with_search_path(&direct, TEST_SCHEMA)
        );
    }

    /// What another build left in `public` stays out of the way of a store
    /// opened on the shared URL.
    #[test]
    fn a_store_on_the_shared_url_creates_its_tables_outside_public() {
        let _guard = crate::lock_pg_test();
        let mut client = match crate::pg_tls::connect(&postgres_url_from_env()) {
            Ok(client) => client,
            Err(err) => {
                crate::pg_skip::unreachable_pg_or_skip("postgres test url tests", &err);
                return;
            }
        };
        let schema: String = client
            .query_one("SELECT current_schema()::text", &[])
            .expect("read current_schema")
            .get(0);
        assert_eq!(schema, TEST_SCHEMA);
    }

    /// A query string on the base URL must survive the scratch-database swap.
    #[test]
    fn scratch_url_keeps_a_query_string() {
        assert_eq!(
            with_database("postgres://u:p@h:5432/clio?sslmode=disable", "scratch"),
            "postgres://u:p@h:5432/scratch?sslmode=disable"
        );
    }

    /// A plain URL with no options keeps its existing shape.
    #[test]
    fn scratch_url_without_options_is_unchanged_in_shape() {
        assert_eq!(
            with_database("postgres://u:p@h:5432/clio", "scratch"),
            "postgres://u:p@h:5432/scratch"
        );
    }

    /// Several options survive together, in order.
    #[test]
    fn scratch_url_keeps_several_options() {
        assert_eq!(
            with_database(
                "postgres://u:p@h:5432/clio?sslmode=require&connect_timeout=10",
                "scratch"
            ),
            "postgres://u:p@h:5432/scratch?sslmode=require&connect_timeout=10"
        );
    }

    #[test]
    fn read_only_url_adds_startup_options_without_dropping_query_values() {
        use std::str::FromStr;

        for (url, expected_query, expected_options) in [
            (
                "postgres://u:p@h:5432/clio",
                "options=-c%20default_transaction_read_only%3Don",
                "-c default_transaction_read_only=on",
            ),
            (
                "postgres://u:p@h:5432/clio?sslmode=disable",
                "sslmode=disable&options=-c%20default_transaction_read_only%3Don",
                "-c default_transaction_read_only=on",
            ),
            (
                "postgres://u:p@h:5432/clio?options=-c%20search_path%3Dfixture",
                "options=-c%20search_path%3Dfixture%20-c%20default_transaction_read_only%3Don",
                "-c search_path=fixture -c default_transaction_read_only=on",
            ),
            (
                "postgres://u:p@h:5432/clio?options=-csearch_path%3Da&options=-csearch_path%3Db",
                "options=-csearch_path%3Da&options=-csearch_path%3Db%20-c%20default_transaction_read_only%3Don",
                "-csearch_path=b -c default_transaction_read_only=on",
            ),
        ] {
            let result = postgres_read_only_url(url);
            assert!(result.ends_with(expected_query), "{result}");
            let config = tokio_postgres::Config::from_str(&result).expect("driver parses URL");
            assert_eq!(config.get_options(), Some(expected_options));
        }
    }
}
