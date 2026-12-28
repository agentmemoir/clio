// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `tool_invoke` wrapper: it checks the
//! wrapper arguments against the published declaration, refuses a name that
//! cannot be invoked, and answers with the target tool's own `tools/call`
//! result unchanged.
//!
//! ## Owns
//! - The discovery switch, read through the runtime, that decides whether the
//!   wrapper is reachable and the flag that overrides it
//! - Checking the wrapper arguments, and the refusal a failure produces
//! - Refusing a discovery tool, or a name the visible view does not advertise,
//!   before dispatch
//! - The recursion refusal a discovery name gets at the shared execute path
//!
//! ## Does not own
//! - Executing the target, counting it, or shaping its response (see `protocol`)
//! - What a business tool accepts (see `arg_contract`)
//! - The published declarations of the three discovery tools (see
//!   `discovery_tool_defs`)
//!
//! ## Boundary
//!
//! Changes to how a wrapped call is validated, refused, or routed should
//! normally require changes here. Changes to what a target tool accepts or
//! returns should not: the target's own response is handed back untouched.
//!
//! Keep this module focused on the wrapper, and leave the target's response
//! alone.

use crate::protocol::{McpHandler, RpcError, invalid_params, tool_call_envelope, unknown_tool};
use crate::runtime::McpState;
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};

/// The wrapper tool this module serves.
pub(crate) const TOOL_INVOKE: &str = "tool_invoke";

/// Whether this deployment exposes the discovery tools.
///
/// The runtime accessor answers with the switch a transport installed ahead of
/// the document, else `mcp.discovery`. An absent key, an off value, or an
/// unreadable one keeps them off, so a deployment that never sets it neither
/// lists the helpers nor calls one by name.
pub(crate) fn enabled(state: &McpState) -> bool {
    let Ok(runtime) = state.config.lock() else {
        return false;
    };
    runtime.mcp_discovery()
}

/// Whether the embedded discovery document declares `name`.
///
/// The document is the one place the three helper names are written, so this
/// predicate cannot drift from the declarations the listing publishes.
fn is_discovery(name: &str) -> bool {
    crate::discovery_tool_defs::definitions()
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
}

/// The refusal for a name the wrapper will not hand to dispatch, or `None` when
/// the name may run.
///
/// A discovery target would re-enter the wrapper family, so it is refused first,
/// by name. A business target must be one the view `tools/list` advertises, which
/// is the bound catalog narrowed to the active profile: the snapshot decides, so
/// a name the profile hides and a name nothing binds get the same `unknown tool`
/// answer and a caller cannot tell one from the other.
fn refused_target(state: &McpState, target: &str) -> Result<Option<AmError>, RpcError> {
    if is_discovery(target) {
        return Ok(Some(AmError::new(
            ErrorCode::InvalidArgument,
            format!("`{target}` is a discovery tool, so `{TOOL_INVOKE}` will not call it"),
        )));
    }
    if !crate::tools_page::visible_view(state)?.advertises(target) {
        return Err(unknown_tool(target));
    }
    Ok(None)
}

/// The recursion refusal for `name`, or `None` when it is a business tool.
///
/// Every name-routed dispatch passes through the shared execute path, so the
/// guard there refuses a discovery name whatever route named it — a direct
/// call, or a chain that reached the path indirectly.
pub(crate) fn recursion_refusal(name: &str) -> Option<RpcError> {
    if is_discovery(name) {
        return Some(invalid_params(format!("unknown tool `{name}`")));
    }
    None
}

/// Answer a failure of ours as a `tools/call` result, shaped for `name`.
///
/// The envelope is the same one a direct call builds: the text block holds the
/// serialized payload, and `name` decides whether it is also in
/// `structuredContent`.
fn refusal(name: &str, err: AmError) -> Value {
    let result = crate::write_tools::tool_result(Err(err));
    let has_schema = crate::schema_output_defs::output_schema(name).is_some();
    tool_call_envelope(&result, has_schema)
}

/// Serve one `tool_invoke` `tools/call`, whose `params` carry the wrapper
/// arguments.
///
/// The wrapper is validated by the same argument contract a direct call uses,
/// and its failure names the wrapper and the failing field. A target that
/// cannot be invoked is refused before anything is recorded, and a target the
/// visible view does not advertise is refused as an `unknown tool`, exactly as a
/// direct call to it is. A target that can is answered by the shared execute
/// path, so the response is the one a direct call to that target produces, byte
/// for byte, and only the target is counted.
///
/// # Errors
/// The target's result reports a failed co-activation durability handoff, or the
/// effective configuration names a tool profile this build does not know and no
/// installed selection governs the view.
pub(crate) fn invoke(state: &McpState, params: &Value) -> Result<Value, RpcError> {
    let empty = json!({});
    let wrapper_args = params.get("arguments").unwrap_or(&empty);
    if let Err(err) = crate::arg_contract::check(TOOL_INVOKE, wrapper_args) {
        let message = format!("{TOOL_INVOKE}: {}", err.message);
        return Ok(refusal(TOOL_INVOKE, AmError::new(err.code, message)));
    }
    let target = wrapper_args
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // `{}` is the absent-arguments default the declaration publishes.
    let target_args = wrapper_args
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(err) = refused_target(state, target)? {
        return Ok(refusal(TOOL_INVOKE, err));
    }
    if let Err(err) = crate::arg_contract::check(target, &target_args) {
        // A fault the contract already attributes to the tool keeps its message,
        // so the target is named once and the failing field is still named.
        let message = if err.message.contains(target) {
            err.message
        } else {
            format!("{target}: {}", err.message)
        };
        return Ok(refusal(target, AmError::new(err.code, message)));
    }
    McpHandler::execute_tool_call(
        state,
        target,
        &target_args,
        crate::tools_page::ToolScope::Advertised,
    )
}

#[cfg(test)]
#[path = "catalog_invoke_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "catalog_invoke_examples_tests.rs"]
mod examples_tests;

#[cfg(test)]
#[path = "catalog_invoke_confirmation_tests.rs"]
mod confirmation_tests;

#[cfg(test)]
#[path = "catalog_invoke_gate_fixture_tests.rs"]
mod gate_fixture_tests;

#[cfg(test)]
#[path = "catalog_invoke_hidden_target_tests.rs"]
mod hidden_target_tests;
