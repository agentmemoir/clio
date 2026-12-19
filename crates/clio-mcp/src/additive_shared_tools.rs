// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! The `shared_*` wrappers: the shared-bank gate, the forced `bank="shared"`
//! routing, and the check that the wrapped target is advertised.

use crate::runtime::{McpState, SHARED_BANK};
use crate::write_tools::opt_str;
use clio_types::{AmError, ErrorCode};
use serde_json::Value;

/// Shared-surface authorization gate + forced `bank="shared"` routing.
pub(crate) fn shared_args(state: &McpState, name: &str, args: &Value) -> Result<Value, AmError> {
    if !state.shared_enabled {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!("`{name}` requires the deployment to enable the shared bank surface"),
        ));
    }
    if opt_str(args, "bank").is_some() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("`{name}` routes exclusively to the `{SHARED_BANK}` bank; do not pass `bank`"),
        ));
    }
    if opt_str(args, "actor").is_none() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("`{name}` requires explicit caller attribution (`actor`)"),
        ));
    }
    let mut shared = args.clone();
    shared["bank"] = Value::from(SHARED_BANK);
    Ok(shared)
}

/// `shared_store(...)`: gated write into the dedicated shared bank, dispatched
/// under the same scope as the call that named `shared_store`.
pub(crate) fn shared_store(
    state: &McpState,
    args: &Value,
    scope: crate::tools_page::ToolScope,
) -> Result<Value, AmError> {
    let shared = shared_args(state, "shared_store", args)?;
    crate::tools_page::require_advertised(state, "store", scope)?;
    Ok(crate::write_tools::dispatch_in_scope(
        state, "store", &shared, scope,
    ))
}

/// `shared_retrieve(query, ...)`: hybrid search scoped to the shared bank.
pub(crate) fn shared_retrieve(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let shared = shared_args(state, "shared_retrieve", args)?;
    crate::tools_page::require_advertised(
        state,
        "retrieve",
        crate::tools_page::ToolScope::Advertised,
    )?;
    crate::read_retrieve::dispatch(state, "retrieve", &shared)
        .expect("retrieve is a bound read tool")
}

/// `shared_discard(item_id, reason, confirm)`: confirmed ops removal from the
/// shared bank (telemetry written by the discard path), dispatched under the
/// same scope as the call that named `shared_discard`.
pub(crate) fn shared_discard(
    state: &McpState,
    args: &Value,
    scope: crate::tools_page::ToolScope,
) -> Result<Value, AmError> {
    let shared = shared_args(state, "shared_discard", args)?;
    crate::tools_page::require_advertised(state, "discard", scope)?;
    Ok(crate::write_tools::dispatch_in_scope(
        state, "discard", &shared, scope,
    ))
}

#[cfg(test)]
#[path = "additive_tools_shared_tests.rs"]
mod additive_tools_shared_tests;
