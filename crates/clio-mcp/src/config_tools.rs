// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP config/ranking surface:
//! routing `config_get`, `config_set`, `config_profiles`,
//! `config_profile_apply`, `ranking_env_get`, and `ranking_env_set` to the
//! `clio-config` `Runtime`.
//!
//! ## Owns
//! - Argument decode and result shaping for these six tool names
//! - The runtime lock (config tools serialize on `McpState.config`)
//! - The apply call after an applied `ranking_env_set` or a successful
//!   `config_profile_apply`, made only once the runtime guard is released
//! - The tool-view announce after a mutation that can change the visible list
//! - Asking the provider-destination rule before a `config_set` reaches the
//!   runtime (the rule itself lives in `provider_destination`)
//!
//! ## Does not own
//! - Config resolution, validation, or ranking math (`clio-config` owns those;
//!   this module never re-implements them)
//! - Secret masking rules (`clio_config::secret`; every view is already masked)
//! - The retention-profile tools (see `retention_tools`)
//!
//! ## Boundary
//!
//! Changes to config/ranking argument decode or response shaping should
//! normally require changes here. Changes to config semantics should not
//! require changes here.
//!
//! Keep this module focused on the MCP config/ranking surface.

use crate::read_tools::tool_result_value;
use crate::runtime::McpState;
use clio_config::ranking::RankingEnvPatch;
use clio_config::{ConfigScope, Runtime};
use clio_types::{AmError, ErrorCode};
use serde_json::Value;

/// Route a read-side config/ranking tool.
pub(crate) fn dispatch_read(state: &McpState, name: &str, args: &Value) -> Result<Value, AmError> {
    let rt: std::sync::MutexGuard<'_, Runtime> =
        state.config.lock().expect("config runtime mutex poisoned");
    match name {
        "config_get" => tool_result_value(rt.config_get(path_of(args))),
        "config_profiles" => tool_result_value(rt.config_profiles()),
        "ranking_env_get" => tool_result_value(rt.ranking_env_get()),
        other => Err(AmError::not_implemented(other)),
    }
}

/// Route a mutating config/ranking tool.
pub(crate) fn dispatch_write(state: &McpState, name: &str, args: &Value) -> Result<Value, AmError> {
    state.authorize_admin()?;
    let mut rt: std::sync::MutexGuard<'_, Runtime> =
        state.config.lock().expect("config runtime mutex poisoned");
    match name {
        "config_set" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let value = args.get("value").cloned().unwrap_or(Value::Null);
            let scope = ConfigScope::parse(scope_of(args))?;
            crate::provider_destination::refuse_private_allow_hosts(path, &value)?;
            crate::provider_destination::refuse_saved_allow_hosts(path, scope)?;
            refuse_saved_destination(path, scope)?;
            let outcome = tool_result_value(rt.config_set(path, value, scope));
            // The announce reads the same runtime, so the guard must be gone
            // before it runs. A failed set changes no tool view.
            drop(rt);
            if outcome.is_ok() {
                state.replace_tool_view();
            }
            outcome
        }
        "config_profile_apply" => {
            let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
            let outcome = tool_result_value(rt.config_profile_apply(name));
            // The apply path locks the same runtime, so the guard must be gone
            // before it runs. A failed apply changes no ranking environment
            // and no tool view.
            drop(rt);
            if outcome.is_ok() {
                state.apply_ranking_policy();
                state.replace_tool_view();
            }
            outcome
        }
        "ranking_env_set" => {
            let patch: RankingEnvPatch = match args.get("patch") {
                Some(p) => serde_json::from_value(p.clone()).map_err(|e| {
                    AmError::new(
                        ErrorCode::InvalidType,
                        format!("invalid ranking patch: {e}"),
                    )
                })?,
                None => RankingEnvPatch::default(),
            };
            let dry_run = args
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let outcome = tool_result_value(rt.ranking_env_set(&patch, dry_run));
            // The apply path locks the same runtime, so the guard must be gone
            // before it runs. A failed set and a dry run apply nothing.
            drop(rt);
            if outcome.is_ok() && !dry_run {
                state.apply_ranking_policy();
            }
            outcome
        }
        other => Err(AmError::not_implemented(other)),
    }
}

/// Config paths an MCP caller may not save at deployment scope, beyond
/// `provider.allow_hosts` (see `provider_destination::refuse_saved_allow_hosts`).
///
/// A deployment-scope set is saved to the deployment file, and after a restart
/// every entry in that file is read as the operator's own; the file does not
/// record who wrote an entry. Each path here decides where the server connects
/// or what it trusts, so a saved value would hand an MCP caller operator
/// authority:
///
/// - `sync.allow_remotes`: the sync remotes a later call may connect to.
/// - `extract.url`, `embed.url`, `rerank.url`: the endpoints stored text and the
///   configured key are sent to.
/// - `store.database_url`, `store.sqlite_path`: where every stored memory is
///   written.
/// - `sync.tls_ca`: the root a sync TLS peer is trusted by.
/// - `sync.tls_cert`, `sync.tls_key`: the identity the sync server presents.
/// - `sync.allow_public_bind`: whether `sync_serve` may bind a non-loopback
///   address.
/// - `sync.trust_erasure_carriers`: whether a pulled erasure carrier records a
///   denial, which cannot be undone. It refuses a subject in every bank it covers,
///   and in every bank that uses the shared key when that key is destroyed.
/// - `sync.max_envelope_skew_secs`: how old a signed push envelope may be.
///
/// The `credentials.*` keys stay settable: a key is a value the caller
/// supplies, and with the endpoints above refused it reaches only an endpoint
/// the operator named. Every other settable path names no destination, no
/// trust root and no exposure grant.
pub(crate) const OPERATOR_SAVED_PATHS: &[&str] = &[
    "sync.allow_remotes",
    "extract.url",
    "embed.url",
    "rerank.url",
    "store.database_url",
    "store.sqlite_path",
    "sync.tls_ca",
    "sync.tls_cert",
    "sync.tls_key",
    "sync.allow_public_bind",
    "sync.trust_erasure_carriers",
    "sync.max_envelope_skew_secs",
];

/// Refuse an MCP `deployment`-scope `config_set` of an [`OPERATOR_SAVED_PATHS`]
/// entry. A `session` set still applies for the life of this process.
///
/// # Errors
/// [`ErrorCode::Forbidden`] naming the scopes and operator paths that remain.
fn refuse_saved_destination(path: &str, scope: ConfigScope) -> Result<(), AmError> {
    if scope != ConfigScope::Deployment || !OPERATOR_SAVED_PATHS.contains(&path) {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        format!(
            "an MCP caller may not save {path} at deployment scope, because a saved value is \
             read as the operator's own after a restart; set it with scope `session` for this \
             process, or set it in the config file, with `clio config set`, or with its \
             environment variable"
        ),
    ))
}

/// Optional dotted config path; an omitted or empty path reads the whole
/// effective document (matching `clio-config` semantics).
fn path_of(args: &Value) -> Option<&str> {
    args.get("path").and_then(Value::as_str)
}

fn scope_of(args: &Value) -> &str {
    args.get("scope")
        .and_then(Value::as_str)
        .unwrap_or("session")
}

#[cfg(test)]
#[path = "config_tools_tests.rs"]
mod config_tools_tests;

#[cfg(test)]
#[path = "config_tools_trust_tests.rs"]
mod config_tools_trust_tests;

#[cfg(test)]
#[path = "config_tools_saved_tests.rs"]
mod config_tools_saved_tests;
