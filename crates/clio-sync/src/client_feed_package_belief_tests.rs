// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the identity of a belief mutation.
//!
//! ## Owns
//! - The identity by stamp and the identity by content
//! - The change stamp a corrected belief states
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

/// Two nodes can correct one context in the same second. A peer that takes the
/// second record for a repeat of the first never sees the other text.
#[test]
fn two_contexts_under_one_stamp_have_two_identities() {
    let config = sealed_cfg(&crate::credential_fixtures::secret(
        "belief-context-identity",
    ));
    let id = |context: &str| {
        let mut belief = belief("b-1");
        belief.context = Some(context.into());
        let sent = belief_mutation(&config, BANK, STAMP, &belief).expect("package");
        sent.sync_mutation_id
    };
    assert_ne!(id("one"), id("other"));
    assert_eq!(id("one"), id("one"), "a repeated send is a duplicate");
}

/// The greatest time of a row as text can be an earlier instant than its context
/// correction, and a peer takes no correction that is later than its record.
#[test]
fn a_record_is_never_stamped_before_its_correction() {
    let config = sealed_cfg(&crate::credential_fixtures::secret(
        "belief-correction-stamp",
    ));
    let corrected = "2026-03-01T22:00:00Z";
    let mut belief = belief("b-1");
    belief.context = Some("corrected".into());
    belief.context_as_of = Some(corrected.into());
    for (stamp, stated) in [
        ("2026-03-02T00:00:00+05:00", corrected),
        ("2026-03-02T00:00:00Z", "2026-03-02T00:00:00Z"),
    ] {
        let sent = belief_mutation(&config, BANK, stamp, &belief).expect("package");
        assert_eq!(sent.transaction_time, stated);
    }
}
