// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the default graph expander, which adds no candidate.
//!
//! ## Owns
//! - The empty-result assertion for [`NoopGraphExpander`]
//!
//! ## Does not own
//! - Graph expansion inside a retrieval (`hybrid_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the default expander.

use super::*;

#[test]
fn the_default_expander_adds_no_candidate() {
    let added = NoopGraphExpander
        .expand("bank", &["seed".to_string()], 2)
        .expect("the default expander cannot fail");
    assert_eq!(added, Vec::<String>::new());
}
