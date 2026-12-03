// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `retrieve` warning that tells the caller
//! when the queried bank still has index jobs waiting.
//!
//! ## Owns
//! - `add_pending_warning`: one entry in the reply's top-level `warnings`
//!
//! ## Does not own
//! - The retrieve binding (`read_retrieve`)
//! - The index queue and its count (`index_drain` / `runtime_index`)
//!
//! ## Boundary
//!
//! Changes to how `retrieve` reports a waiting queue should normally require
//! changes here. Changes to the drain or to its counts should not.
//!
//! Keep this module focused on the pending-index warning.

use crate::runtime::McpState;
use serde_json::Value;

/// Add a warning to `reply` when `bank` still has index jobs queued. A count
/// that cannot be read is a warning too, so the read itself never fails here.
pub(crate) fn add_pending_warning(state: &McpState, bank: &str, reply: &mut Value) {
    let warning = match state.index_status_json(bank) {
        Ok(status) => match status["pending_jobs"].as_u64() {
            Some(0) => return,
            Some(pending) => {
                format!("{pending} index jobs still queued for this bank; results may omit them")
            }
            None => "index queue count unavailable; results may omit queued items".to_owned(),
        },
        Err(error) => format!(
            "index queue count failed ({}); results may omit queued items",
            error.code
        ),
    };
    if let Some(warnings) = reply["warnings"].as_array_mut() {
        warnings.push(Value::String(warning));
    }
}

#[cfg(test)]
#[path = "read_pending_warning_tests.rs"]
mod read_pending_warning_tests;
