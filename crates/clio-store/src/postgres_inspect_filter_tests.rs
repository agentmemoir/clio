// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the inspector's episodic-type and
//! data-subject filters and the task named on a row, on Postgres.
//!
//! ## Owns
//! - The Postgres run of the shared inspector filter contract
//!
//! ## Does not own
//! - The contract itself (`sqlite_inspect_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::postgres_belief::postgres_belief_context_tests::open_pg;
use crate::sqlite_inspect::sqlite_inspect_tests::assert_filters;

#[test]
fn postgres_filters_by_episodic_type_and_subject_and_names_the_task() {
    let (_guard, store, _kms) = open_pg();
    assert_filters(&store);
}
