// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the shared copy-owner rules on SQLite.
//!
//! ## Owns
//! - One test per rule on an in-memory store
//!
//! ## Does not own
//! - The rules themselves (`copy_owner_fixtures`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::copy_owner_fixtures as rules;
use crate::erase_test_support::local_kms;
use crate::sqlite::SqliteStore;

fn store() -> SqliteStore {
    SqliteStore::open_in_memory(local_kms()).expect("sqlite")
}

#[test]
fn an_erasure_takes_owned_and_unknown_copies() {
    rules::an_erasure_takes_owned_and_unknown_copies(&store());
}

#[test]
fn a_relayed_copy_alone_is_erased() {
    rules::a_relayed_copy_alone_is_erased(&store());
}

#[test]
fn a_backfill_records_each_missing_owner_once() {
    rules::a_backfill_records_each_missing_owner_once(&store());
}

#[test]
fn an_owner_is_found_through_local_records() {
    rules::an_owner_is_found_through_local_records(&store());
}

#[test]
fn a_reopened_dead_letter_keeps_its_owner_with_its_envelope() {
    rules::a_reopened_dead_letter_keeps_its_owner_with_its_envelope(&store());
}

#[test]
fn an_unreadable_row_is_blanked_as_it_was_read() {
    rules::an_unreadable_row_is_blanked_as_it_was_read(&store());
}
