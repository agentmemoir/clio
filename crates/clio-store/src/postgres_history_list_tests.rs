// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the bank-wide task and failure pages
//! on Postgres against the contract the SQLite twin answers.
//!
//! ## Owns
//! - The Postgres run of the shared page contract
//!
//! ## Does not own
//! - The contract itself (`sqlite_history_list_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::postgres_belief::postgres_belief_context_tests::open_pg;
use crate::sqlite_history_list::sqlite_history_list_tests::assert_pages;

#[test]
fn postgres_pages_tasks_and_failures_of_one_bank() {
    let (_guard, store, _kms) = open_pg();
    assert_pages(&store);
}
