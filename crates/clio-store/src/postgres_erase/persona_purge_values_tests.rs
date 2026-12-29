// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres proof that an erasure takes the
//! persona rows and the continuous attribute rows of a bank.
//!
//! ## Owns
//! - The Postgres statements behind the shared cases
//! - The erasure in a database whose audit trigger is the one of an earlier version
//!
//! ## Does not own
//! - The cases (`bank_values_fixtures`)
//! - SQLite parity (`sqlite_erase_purge`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Every case runs in a
//! private schema (`ScopedSchema`).

use crate::bank_values_fixtures::{
    ValuesStore, an_erasure_finds_a_bank_that_holds_only_values,
    an_erasure_takes_the_values_of_the_bank, an_erasure_takes_the_values_of_the_decided_banks,
    the_values_leave_only_the_rows_of_observations,
};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_erase::note_purge::note_purge_tests::tables_holding;
use clio_types::AmError;

impl ValuesStore for PostgresStore {
    fn rows_in(&self, table: &str, bank: &str) -> i64 {
        self.with_client(|client| {
            let count = format!("SELECT COUNT(*) FROM {table} WHERE bank_id = $1");
            let row = client.query_one(&count, &[&bank]).am("test count")?;
            Ok(row.get(0))
        })
        .expect("count")
    }

    fn tables_with(&self, text: &str) -> Vec<String> {
        tables_holding(self, text)
    }

    fn change(&self, statement: &str) -> Result<u64, AmError> {
        self.with_client(|client| client.execute(statement, &[]).am("test change"))
    }

    fn detail_without_values() -> String {
        "audit_detail_without_values(audit_detail_without_notes(detail_json))".into()
    }
}

#[test]
fn postgres_erasure_takes_the_persona_and_continuous_values_of_its_bank() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    an_erasure_takes_the_values_of_the_bank(&schema.open());
}

#[test]
fn postgres_erasure_takes_values_only_in_the_banks_it_was_given() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    an_erasure_takes_the_values_of_the_decided_banks(&schema.open());
}

#[test]
fn postgres_bank_that_holds_only_persona_or_continuous_values_can_be_erased() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    an_erasure_finds_a_bank_that_holds_only_values(&schema.open());
}

#[test]
fn postgres_audit_trigger_accepts_the_erasure_of_values_in_observations_alone() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    the_values_leave_only_the_rows_of_observations(&schema.open());
}

#[test]
fn postgres_database_of_an_earlier_version_lets_its_values_be_erased() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    drop(schema.open());
    // The stamp of the version before this one, which had no helper for the values.
    schema
        .execute(
            "CREATE OR REPLACE FUNCTION audit_events_immutable() RETURNS trigger
             LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'audit_events is append-only: % rejected', TG_OP; END; $$;
             DROP FUNCTION audit_detail_without_values(text);
             UPDATE schema_settings SET value = '5' WHERE key = 'postgres_bootstrap_version';",
        )
        .expect("earlier database");
    an_erasure_takes_the_values_of_the_bank(&schema.open());
}
