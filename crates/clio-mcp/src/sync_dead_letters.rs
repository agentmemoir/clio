// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP `sync_dead_letter_list` tool: its
//! arguments, its bank gate, and the page it returns.
//!
//! ## Owns
//! - `banks`, `limit`, and `offset` decoding and the list envelope
//! - Passing every listed bank through the per-bank gate before the read
//!
//! ## Does not own
//! - The per-bank gate (`runtime_context`) and the `banks` decoder
//!   (`sync_tools`)
//! - The read and what a row holds (`clio-store`)
//! - The acknowledgement of a row (`sync_ack`)
//!
//! ## Boundary
//!
//! Changes to the arguments, the gate, or the envelope of this list should
//! normally require changes here.
//!
//! Keep this module focused on the dead-letter list tool.

use crate::read_tools::opt_usize;
use crate::runtime::McpState;
use crate::sync_tools::banks_of;
use clio_types::AmError;
use serde_json::{Value, json};

/// The page size a caller gets when it does not choose one.
const DEFAULT_LIMIT: usize = 50;

/// The largest page a caller gets.
const MAX_LIMIT: usize = 200;

/// `sync_dead_letter_list(banks?, limit?, offset?)`: the open dead letters of
/// the banks, oldest first, without their content. Every bank passes the gate
/// `sync_status` applies before any row is read.
#[inline(never)]
pub(crate) fn list_tool(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let banks = banks_of(state, args)?;
    for bank in &banks {
        state.require_sync_bank(bank)?;
    }
    let limit = opt_usize(args, "limit")
        .unwrap_or(DEFAULT_LIMIT)
        .min(MAX_LIMIT);
    let offset = opt_usize(args, "offset").unwrap_or(0);
    let (rows, total) = state.sync.dead_letter_open_page(&banks, limit, offset)?;
    Ok(json!({"dead_letters": rows, "total": total, "limit": limit, "offset": offset}))
}

#[cfg(test)]
#[path = "sync_dead_letters_tests.rs"]
mod sync_dead_letters_tests;
