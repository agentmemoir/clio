// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite proof that an erasure takes the
//! persona rows and the continuous attribute rows of a bank.
//!
//! ## Owns
//! - The SQLite statements behind the shared cases
//! - The erasure in a file whose audit trigger is the one of an earlier version
//!
//! ## Does not own
//! - The cases (`bank_values_fixtures`)
//! - Postgres parity (`postgres_erase::persona_purge`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::bank_values_fixtures::{
    ValuesStore, an_erasure_finds_a_bank_that_holds_only_values,
    an_erasure_takes_the_values_of_the_bank, an_erasure_takes_the_values_of_the_decided_banks,
    the_values_leave_only_the_rows_of_observations,
};
use crate::erase_test_support::local_kms;
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_notes::{detail_without_values, sqlite_erase_notes_tests::tables_holding};
use crate::test_unique::scratch_dir;
use clio_types::AmError;

impl ValuesStore for SqliteStore {
    fn rows_in(&self, table: &str, bank: &str) -> i64 {
        self.with_conn(|conn| {
            let count = format!("SELECT COUNT(*) FROM {table} WHERE bank_id = ?1");
            conn.query_row(&count, [bank], |row| row.get(0))
                .am("test count")
        })
        .expect("count")
    }

    fn tables_with(&self, text: &str) -> Vec<String> {
        tables_holding(self, text)
    }

    fn change(&self, statement: &str) -> Result<u64, AmError> {
        self.with_conn(|conn| {
            let changed = conn.execute(statement, []).am("test change")?;
            Ok(changed as u64)
        })
    }

    fn detail_without_values() -> String {
        detail_without_values()
    }
}

#[test]
fn an_erasure_takes_the_persona_and_continuous_values_of_its_bank() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    an_erasure_takes_the_values_of_the_bank(&store);
}

#[test]
fn an_erasure_takes_values_only_in_the_banks_it_was_given() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    an_erasure_takes_the_values_of_the_decided_banks(&store);
}

#[test]
fn a_bank_that_holds_only_persona_or_continuous_values_can_be_erased() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    an_erasure_finds_a_bank_that_holds_only_values(&store);
}

#[test]
fn the_audit_trigger_accepts_the_erasure_of_values_in_observations_alone() {
    let store = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    the_values_leave_only_the_rows_of_observations(&store);
}

#[test]
fn a_file_with_the_audit_trigger_of_an_earlier_version_lets_its_values_be_erased() {
    let dir = scratch_dir("erase-values");
    let path = dir.join("clio.db");
    let kms = local_kms();
    let store = SqliteStore::open(&path, kms.clone()).expect("sqlite");
    store
        .test_execute(
            "CREATE TRIGGER audit_events_no_rewrite BEFORE UPDATE ON audit_events
             BEGIN SELECT RAISE(ABORT, 'audit_events is append-only: UPDATE rejected'); END;",
        )
        .expect("earlier trigger");
    drop(store);

    let store = SqliteStore::open(&path, kms).expect("reopen");
    an_erasure_takes_the_values_of_the_bank(&store);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}
