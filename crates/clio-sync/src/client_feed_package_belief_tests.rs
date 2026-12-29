// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the identity of a belief mutation.
//!
//! ## Owns
//! - The identity by stamp and the identity by content
//!
//! ## Does not own
//! - The other packaging rules (`client_feed_package_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a belief version gets another identity; they never change
//! the packaging.
//!
//! Keep this module focused on belief identities.

use super::{belief_mutation, changed_belief_mutation};
use crate::client_feed_package_fixtures::{BANK, STAMP, belief, sealed_cfg};
use clio_types::{ConfidenceEntry, SourceType};

#[test]
fn a_belief_that_changed_without_a_new_stamp_has_a_new_identity() {
    let config = sealed_cfg(&crate::credential_fixtures::secret("belief-identity"));
    let first = belief("b-1");
    let mut second = first.clone();
    let older = ConfidenceEntry::new("2025-12-01", 0.3, "ev", SourceType::UserStated);
    second.confidence_history.insert(0, older.expect("entry"));

    let sent = belief_mutation(&config, BANK, STAMP, &first).expect("package");
    let id = |changed| {
        let mutation = changed_belief_mutation(&config, BANK, STAMP, changed).expect("package");
        assert_eq!(mutation.transaction_time, sent.transaction_time);
        assert_eq!(mutation.entity_id, sent.entity_id);
        mutation.sync_mutation_id
    };
    assert_ne!(id(&second), sent.sync_mutation_id);
    assert_ne!(id(&second), id(&first), "the content names the version");
    assert_eq!(id(&second), id(&second), "a repeated send is a duplicate");
}
