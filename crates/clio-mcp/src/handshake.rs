// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the stdio clients that open with
//! `initialize` and send no request metadata.
//!
//! ## Owns
//! - The rule that picks the handshake or the stateless rules for a stdio frame
//! - The `initialize` result and the one handshake revision it names
//! - What `initialize` established for one stdio session
//!
//! ## Does not own
//! - The stateless revision's request rules (see `stateless`)
//! - Tool listing and tool calls (see `protocol`)
//! - Framing and the serving loop (see `stdio`)
//!
//! ## Boundary
//!
//! Changes to how a handshake client is served should normally require changes
//! here. Changes to the stateless revision or a tool should not.
//!
//! Keep this module focused on the handshake.

use crate::protocol::McpHandler;
use crate::runtime::McpState;
use crate::stateless::{self, Transport};
use serde_json::{Value, json};

/// The revision `initialize` answers with, whatever revision the client names.
const HANDSHAKE_REVISION: &str = "2025-11-25";

/// What `initialize` established for one stdio session.
#[derive(Default)]
pub(crate) struct Session {
    /// This process saw `initialize`.
    opened: bool,
    /// The `clientInfo` that `initialize` sent, when it sent one.
    client_info: Option<Value>,
}

/// Answer one stdio frame of `session`.
///
/// A request that declares its revision in `_meta` gets the stateless rules.
/// A request that declares none is a handshake request when it is `initialize`
/// or follows one.
pub(crate) fn admit(session: &mut Session, state: &McpState, frame: &str) -> Option<Value> {
    let Ok(msg) = serde_json::from_str::<Value>(frame) else {
        return stateless::admit_stdio(state, frame);
    };
    let method = msg.get("method").and_then(Value::as_str);
    let declares_revision = msg
        .pointer("/params/_meta")
        .is_some_and(|meta| meta.get(stateless::PROTOCOL_VERSION).is_some());
    if declares_revision || !(session.opened || method == Some("initialize")) {
        return stateless::dispatch(state, Transport::Stdio, &msg);
    }
    // A notification, `notifications/initialized` included, is never answered.
    let id = msg.get("id")?;
    match method {
        Some("initialize") => {
            session.opened = true;
            session.client_info = msg.pointer("/params/clientInfo").cloned();
            Some(stateless::ok(id, &initialize_result()))
        }
        Some("ping") => Some(stateless::ok(id, &json!({}))),
        _ => {
            let state = state.with_client(session.client_info.as_ref());
            McpHandler::handle_message_with_state(&state, &msg)
        }
    }
}

/// The `initialize` result. Capabilities and instructions are the ones discovery
/// reports, so the two ways in describe one server.
fn initialize_result() -> Value {
    let discovery = stateless::discovery(Transport::Stdio);
    json!({
        "protocolVersion": HANDSHAKE_REVISION,
        "capabilities": discovery["capabilities"],
        "serverInfo": stateless::server_info(),
        "instructions": discovery["instructions"]
    })
}

#[cfg(test)]
#[path = "handshake_tests.rs"]
mod handshake_tests;
