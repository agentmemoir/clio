// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the correction-chain read on Postgres against
//! the contract the SQLite twin answers.
//!
//! ## Owns
//! - The Postgres run of the shared chain contract
//!
//! ## Does not own
//! - The contract itself (`sqlite_history_item_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::super::sqlite_history_item::sqlite_history_item_tests::assert_item_chains;
use crate::postgres_belief::postgres_belief_context_tests::open_pg;

#[test]
fn postgres_reads_the_chain_of_one_item() {
    let (_guard, store, _kms) = open_pg();
    assert_item_chains(&store);
}
