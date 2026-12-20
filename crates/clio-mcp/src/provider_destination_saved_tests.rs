// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the refusal of an MCP deployment-scope `config_set` that
//! would save a provider host the operator did not name.
//!
//! ## Owns
//! - Behavior coverage for `refuse_saved_mcp_hosts` through the `config_set`
//!   tool
//!
//! ## Does not own
//! - The address-class refusal of an MCP-set entry (`provider_destination_tests`)
//! - The public-only fetch of a host added for this process
//!   (`provider_destination_tests`)
//!
//! ## Boundary
//!
//! These tests break when the saved-host rule changes; they never change it.
//!
//! Keep this module focused on the saved-host rule.

use clio_types::ErrorCode;
use serde_json::{Value, json};

/// A state whose operator allowlist is `hosts`.
fn state_with(hosts: &[&str]) -> std::sync::Arc<crate::runtime::McpState> {
    crate::runtime::McpState::open_with_effective(
        &crate::runtime::McpOpenOptions::default(),
        &json!({ "provider": { "allow_hosts": hosts } }),
    )
    .expect("state")
}

fn set(
    state: &crate::runtime::McpState,
    value: &Value,
    scope: &str,
) -> Result<Value, clio_types::AmError> {
    let args = json!({ "path": "provider.allow_hosts", "value": value, "scope": scope });
    crate::config_tools::dispatch_write(state, "config_set", &args)
}

/// Regression for #993: an MCP deployment-scope set saved a host to the
/// deployment file, and after a restart the file gave it operator authority,
/// so its fetch no longer judged the resolved address. The set is now refused
/// before it changes anything.
#[test]
fn a_deployment_set_that_adds_a_host_is_refused_and_changes_nothing() {
    let state = state_with(&["internal.example.com"]);
    let err = set(
        &state,
        &json!(["internal.example.com", "added.example.com"]),
        "deployment",
    )
    .expect_err("an added host is not saved");
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
    assert!(err.message.contains("added.example.com"), "{}", err.message);
    assert_eq!(
        super::allow_hosts_from(&state),
        ["internal.example.com"],
        "the refused set changes nothing"
    );
}

/// A deployment-scope set that names only hosts the operator named, in another
/// spelling, is saved as before, and a session-scope set still adds a host.
#[test]
fn operator_hosts_are_saved_and_a_session_set_still_adds_a_host() {
    let state = state_with(&["internal.example.com", "api.example.com"]);
    set(&state, &json!(["Internal.Example.com."]), "deployment").expect("operator hosts are saved");
    set(&state, &json!(["added.example.com"]), "session").expect("a session set adds a host");
    assert!(super::mcp_added_host(
        &state,
        "https://added.example.com/v1"
    ));
}

/// Another path, and another scope, pass the rule untouched.
#[test]
fn the_rule_reads_only_a_deployment_set_of_the_allowlist() {
    let state = state_with(&["internal.example.com"]);
    let added = json!(["added.example.com"]);
    for (path, scope) in [
        ("provider.allow_hosts", clio_config::ConfigScope::Session),
        ("provider.allow_hosts", clio_config::ConfigScope::Profile),
        ("log.level", clio_config::ConfigScope::Deployment),
    ] {
        assert!(super::refuse_saved_mcp_hosts(&state, path, &added, scope).is_ok());
    }
}
