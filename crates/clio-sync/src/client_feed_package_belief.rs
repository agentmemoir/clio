// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for packaging one belief as a wire mutation.
//!
//! ## Owns
//! - The two identities of a belief mutation: its change stamp, or its content when
//!   it has a context or changed without a new stamp
//! - The change stamp it states, which is never before its context correction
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
use crate::apply::apply_freshness::{canonical_writer_stamp, writer_stamp_millis};
use crate::client::SyncClientConfig;
use crate::protocol::{ENTITY_KIND_BELIEF, SyncMutation};
use clio_store::{context_corrected_at, millis_to_rfc3339};
use clio_types::{AmError, BeliefObject};

/// Package one belief object (full trajectory) as a `belief` upsert. Two nodes can
/// correct a context in one second, so the content names a version with a context.
pub(crate) fn belief_mutation(
    cfg: &SyncClientConfig,
    bank: &str,
    stamp: &str,
    belief: &BeliefObject,
) -> Result<SyncMutation, AmError> {
    if belief.context.is_some() {
        return changed_belief_mutation(cfg, bank, stamp, belief);
    }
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
    let sent = sent_stamp(stamp, belief);
    record_mutation(cfg, bank, &sent, &version, ENTITY_KIND_BELIEF, &plain, None)
}

/// The change stamp to state. A peer takes no correction that is later than its
/// record, and a row's stamp, the greatest of its times as text, can name an
/// earlier instant than the correction when an entry's time has a UTC offset.
fn sent_stamp(stamp: &str, belief: &BeliefObject) -> String {
    let corrected = context_corrected_at(belief.context_as_of.as_deref(), &belief.created_at);
    let changed = canonical_writer_stamp(stamp).ok();
    match (corrected, changed.as_deref().and_then(writer_stamp_millis)) {
        (Some(at), Some(changed)) if at > changed => millis_to_rfc3339(at),
        _ => stamp.to_owned(),
    }
}

#[cfg(test)]
#[path = "client_feed_package_belief_tests.rs"]
mod client_feed_package_belief_tests;
