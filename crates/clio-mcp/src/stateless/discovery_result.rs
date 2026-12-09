// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `server/discover` result: the supported
//! revisions, the transport's list-change flag, the cache hints, and the server
//! identity.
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

/// The `server/discover` result: versions, capabilities, and identity.
#[must_use]
pub(super) fn discover(transport: Transport) -> Value {
    json!({
        "resultType": "complete",
        "supportedVersions": SUPPORTED_REVISIONS,
        "capabilities": { "tools": { "listChanged": transport == Transport::Http } },
        "ttlMs": CACHE_HINTS.ttl_ms,
        "cacheScope": CACHE_HINTS.scope,
        "_meta": result_meta()
    })
}

#[cfg(test)]
#[path = "../discovery_result_tests.rs"]
mod tests;
