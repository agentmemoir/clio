// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for packaging one belief as a wire mutation.
//!
//! ## Owns
//! - The two identities of a belief mutation: its change stamp, or its content when
//!   it changed without a new stamp
//!
//! ## Does not own
//! - The packaging the domain records share (`client_feed_package`)
//! - Which beliefs changed without a new stamp (`clio-store` send queue)
//!
//! ## Boundary
//!
//! Changes to how a belief version is named on the wire should normally require
//! changes here. Changes to what the mutation carries should not.
//!
//! Keep this module focused on belief mutations.

use super::{content_hash, record_mutation};
use crate::client::SyncClientConfig;
use crate::protocol::{ENTITY_KIND_BELIEF, SyncMutation};
use clio_types::{AmError, BeliefObject};

/// Package one belief object (full trajectory) as a `belief` upsert.
pub(crate) fn belief_mutation(
    cfg: &SyncClientConfig,
    bank: &str,
    stamp: &str,
    belief: &BeliefObject,
) -> Result<SyncMutation, AmError> {
    let plain = serde_json::to_value(belief).expect("serialize belief");
    record_mutation(cfg, bank, stamp, stamp, ENTITY_KIND_BELIEF, &plain, None)
}

/// Package a belief that changed without a new change stamp, as an older confidence
/// entry changes it. The peer already holds a mutation named by that stamp and would
/// answer that this one is a duplicate, so the content names it too.
pub(crate) fn changed_belief_mutation(
    cfg: &SyncClientConfig,
    bank: &str,
    stamp: &str,
    belief: &BeliefObject,
) -> Result<SyncMutation, AmError> {
    let plain = serde_json::to_value(belief).expect("serialize belief");
    let version = format!("{stamp} {}", content_hash(cfg, &plain));
    record_mutation(cfg, bank, stamp, &version, ENTITY_KIND_BELIEF, &plain, None)
}

#[cfg(test)]
#[path = "client_feed_package_belief_tests.rs"]
mod client_feed_package_belief_tests;
