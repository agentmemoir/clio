// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the shared Postgres test-database address the
//! test modules of this binary open: the store's test helper.
//!
//! ## Owns
//! - The single `pg_base_url` helper the Postgres test modules share
//!
//! ## Does not own
//! - The variable, its fallback, and the test schema (`clio_store`)
//! - The shared Postgres test lock (`lock_pg_test`)
//! - Schema isolation for parallel tests (`ScopedSchema`)
//!
//! ## Boundary
//!
//! Changes to the shared test-database address should normally require changes
//! in the store's helper. Changes to test locking or schema isolation should not
//! require changes here.
//!
//! Keep this module focused on the shared Postgres test address.

/// The shared test database's URL, in the schema of the tests. A test that opens
/// it holds `lock_pg_test` first.
pub(crate) fn pg_base_url() -> String {
    clio_store::pg_skip::postgres_url_from_env()
}

#[cfg(test)]
mod tests {
    #[test]
    fn issue_1463_the_shared_database_url_names_the_test_schema() {
        let url = super::pg_base_url();

        assert!(
            url.starts_with("postgres://") || url.starts_with("postgresql://"),
            "the shared database URL must use a PostgreSQL scheme"
        );
        assert!(
            url.ends_with("options=-csearch_path%3Dclio_tests%2Cpublic"),
            "the shared database URL must not lead to `public`"
        );
    }
}
