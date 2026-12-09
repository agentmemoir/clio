// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `server/discover` result: the supported
//! revisions, the transport's list-change flag, the cache hints, the server
//! identity, and the instructions for the agent.
//!
//! ## Owns
//! - The shape of the `server/discover` result object
//!
//! ## Does not own
//! - The revision list, the cache hints, and the result metadata (see `stateless`)
//! - Request admission and method routing (see `stateless`)
//!
//! ## Boundary
//!
//! Changes to what discovery reports should normally require changes here.
//! Changes to request admission or routing should not.
//!
//! Keep this module focused on the discovery result.

use super::{CACHE_HINTS, SUPPORTED_REVISIONS, Transport, result_meta};
use serde_json::{Value, json};

/// What the agent is told about Clio: the memory provider, and when to call
/// `retrieve` and `store`.
const INSTRUCTIONS: &str = "Clio is the memory provider for this agent. \
    To answer a recall question, call retrieve first. \
    When the person states a preference, dislike, fact or decision, call store to save it. \
    Store admits the item through the admission gate, and a rejected write returns its reason. \
    Report the store result. Do not say a preference is saved unless store saved it. \
    Pass one short statement to store, not raw conversation text.";

/// The `server/discover` result: versions, capabilities, identity, and instructions.
#[must_use]
pub(super) fn discover(transport: Transport) -> Value {
    json!({
        "resultType": "complete",
        "supportedVersions": SUPPORTED_REVISIONS,
        "capabilities": { "tools": { "listChanged": transport == Transport::Http } },
        "ttlMs": CACHE_HINTS.ttl_ms,
        "cacheScope": CACHE_HINTS.scope,
        "instructions": INSTRUCTIONS,
        "_meta": result_meta()
    })
}

#[cfg(test)]
#[path = "../discovery_result_tests.rs"]
mod tests;
