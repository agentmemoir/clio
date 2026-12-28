// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the refusal of an HTTP `initialize` request,
//! which names the supported revisions so a client of an earlier revision can
//! report them.
//!
//! ## Owns
//! - The unsupported-version refusal of `initialize` and the version it echoes
//!
//! ## Does not own
//! - The supported-revision list and the admission order (see `stateless`)
//! - The status and the error envelope (see `conditional_http`)
//! - The `initialize` answer on stdio (see `handshake`)
//!
//! ## Boundary
//!
//! Changes to what an HTTP `initialize` refusal says should normally require
//! changes here. Changes to the handling of any other method should not.
//!
//! Keep this module focused on the one refusal.

use super::{ERR_UNSUPPORTED_PROTOCOL_VERSION, PROTOCOL_VERSION, SUPPORTED_REVISIONS};
use crate::conditional_http::{Refusal, refusal};
use crate::protocol::RpcError;
use serde_json::{Value, json};

/// The refusal for an `initialize` request, or `None` for any other message.
///
/// The requested version is the one the handshake parameters name, or else the
/// one the request metadata names; a request naming neither echoes none.
#[must_use]
pub(super) fn refuse(body: &Value) -> Option<Refusal> {
    if body.get("id").is_none() || body.get("method")?.as_str()? != "initialize" {
        return None;
    }
    let mut data = json!({ "supported": SUPPORTED_REVISIONS });
    let requested = body
        .pointer("/params/protocolVersion")
        .or_else(|| body.get("params")?.get("_meta")?.get(PROTOCOL_VERSION))
        .and_then(Value::as_str);
    if let Some(requested) = requested {
        data["requested"] = json!(requested);
    }
    let err = RpcError::new(
        ERR_UNSUPPORTED_PROTOCOL_VERSION,
        "Unsupported protocol version",
    )
    .with_data(data);
    Some(refusal(body, &err))
}

#[cfg(test)]
#[path = "../initialize_refusal_tests.rs"]
mod tests;
