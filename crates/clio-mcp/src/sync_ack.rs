// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP `sync_ack_skip` tool: the dry-run
//! and confirmed shapes of an operator acknowledgement of one permanently
//! rejected mutation, the transport gate on the confirmed call, and the bank
//! gate that keeps a bound caller inside its credential's grant.
//!
//! ## Owns
//! - `sync_ack_skip` argument decoding and result shaping
//! - Resolving the acknowledged mutation's bank inside the caller's grant and
//!   passing it to the per-bank gate
//!
//! ## Does not own
//! - The per-bank gate itself (`runtime_context`)
//! - The dead-letter row and ack write (`clio-store`, `clio-sync`)
//! - The other sync surfaces and dispatch (`sync_tools`)
//!
//! ## Boundary
//!
//! Changes to the ack-skip surface or its bank scope should normally require
//! changes here. Changes to sync protocol semantics should not.
//!
//! Keep this module focused on the ack-skip tool and its bank gate.

use crate::runtime::{McpState, now_utc};
use crate::runtime_context::BANK_SCOPE_REFUSAL;
use crate::sync_tools::client_cfg;
use crate::write_tools::{opt_bool, opt_str, req_str};
use clio_sync::prelude::ack_skip;
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};

/// The bank whose dead letter one ack-skip changes, or `None` when no bank
/// holds an open one for `id`.
///
/// Two banks can hold one mutation id, and a discard in one must not drop the
/// change of the other, so an id several banks hold needs `bank`. A bound caller
/// sees only the banks its grant reaches; an id none of them holds is refused,
/// because the row may sit in a bank this credential does not cover. An unbound
/// local caller holds the store and keeps the ungated path.
///
/// # Errors
/// [`ErrorCode::Forbidden`] when no granted bank holds the mutation, or when
/// the bank fails the per-bank gate. [`ErrorCode::InvalidArgument`] when several
/// banks hold it and the call names none.
fn ack_bank(state: &McpState, id: &str, bank: Option<&str>) -> Result<Option<String>, AmError> {
    let mut banks = state.sync.dead_letter_open_banks(id)?;
    banks.retain(|held| bank.is_none_or(|named| named == held));
    let Some(principal) = &state.principal else {
        return one_bank(banks);
    };
    banks.retain(|held| principal.covers_bank(held));
    let Some(bank) = one_bank(banks)? else {
        return Err(AmError::new(ErrorCode::Forbidden, BANK_SCOPE_REFUSAL));
    };
    state.require_sync_bank(&bank)?;
    Ok(Some(bank))
}

/// The only bank of `banks`, or a refusal that lists them.
fn one_bank(mut banks: Vec<String>) -> Result<Option<String>, AmError> {
    if banks.len() > 1 {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!(
                "several banks hold an open dead letter with this mutation id: {}; pass `bank`",
                banks.join(", ")
            ),
        ));
    }
    Ok(banks.pop())
}

/// `sync_ack_skip(sync_mutation_id, bank?, confirm?, reason?)`: operator
/// ack-skip of one permanently rejected mutation. Without `confirm=true` the call
/// is a dry-run shape (`{acked: false, would_ack: id}`); with it, the dead-letter
/// is acknowledged and the pull cursor may advance past the id. The confirmed
/// call passes the transport gate before the dead-letter lookup, and the
/// mutation's bank passes the per-bank gate before the row changes.
#[inline(never)]
pub(crate) fn ack_skip_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let id = req_str(args, "sync_mutation_id")?.to_owned();
    let confirm = opt_bool(args, "confirm", false)?;
    if !confirm {
        return Ok(json!({ "acked": false, "would_ack": id }));
    }
    state.require_authenticated_transport()?;
    let acked = match ack_bank(state, &id, opt_str(args, "bank"))? {
        // Acknowledging a dead letter is a local store write: it needs neither an
        // endpoint, a token, nor keys, so none is read from the call.
        Some(bank) => ack_skip(
            &client_cfg(state, None, None),
            &bank,
            &id,
            &state.resolve_timestamp(args)?,
        )?,
        None => false,
    };
    Ok(json!({
        "acked": acked,
        "sync_mutation_id": id,
        "reason": opt_str(args, "reason"),
        "timestamp": now_utc(),
    }))
}

#[cfg(test)]
#[path = "sync_ack_tests.rs"]
mod sync_ack_tests;
