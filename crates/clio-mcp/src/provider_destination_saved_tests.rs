// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the refusal of an MCP deployment-scope `config_set` that
//! would save the provider allowlist.
//!
//! ## Owns
//! - Behavior coverage for `refuse_saved_allow_hosts` through the `config_set`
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
    assert!(err.message.contains("deployment scope"), "{}", err.message);
    assert_eq!(
        super::allow_hosts_from(&state),
        ["internal.example.com"],
        "the refused set changes nothing"
    );
}

/// A host the operator named only for this run, through the environment or a
/// profile, would outlive that run once saved, so an MCP caller cannot save
/// even an operator host. A session-scope set still adds a host.
#[test]
fn an_operator_host_is_not_saved_and_a_session_set_still_adds_a_host() {
    let state = state_with(&["internal.example.com"]);
    let err = set(&state, &json!(["internal.example.com"]), "deployment")
        .expect_err("an operator host is not saved either");
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
    set(&state, &json!(["added.example.com"]), "session").expect("a session set adds a host");
    assert!(super::mcp_added_host(
        &state,
        "https://added.example.com/v1"
    ));
}

/// Regression for #1021: a host an earlier release let an MCP caller save to
/// the deployment file is read as the operator's own. Each deployment-file
/// entry no operator layer also names is reported, so the operator can keep
/// or remove it; an entry the config file names is not.
#[test]
fn a_saved_host_no_operator_layer_names_is_reported() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clio-saved-hosts-{nanos}"));
    let path = dir.join("deployment.json");
    let mut writer = clio_config::Runtime::with_env_and_deployment_file(&|_| None, &path);
    let _ = writer.config_set(
        "provider.allow_hosts",
        json!(["operator.example.com", "saved.example.com"]),
        clio_config::ConfigScope::Deployment,
    );
    assert!(path.is_file(), "the deployment file was written");
    let mut runtime = clio_config::Runtime::with_env_and_deployment_file(&|_| None, &path);
    runtime
        .load_file_json(r#"{"provider":{"allow_hosts":["OPERATOR.example.com."]}}"#)
        .expect("config file layer");
    assert_eq!(
        super::saved_hosts_outside_operator_layers(&runtime),
        ["saved.example.com"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved value of an operator path is named at start unless an operator
/// layer sets the same value.
#[test]
fn a_saved_path_no_operator_layer_sets_is_reported() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clio-saved-paths-{nanos}"));
    let path = dir.join("deployment.json");
    let mut writer = clio_config::Runtime::with_env_and_deployment_file(&|_| None, &path);
    for (key, value) in [
        ("extract.url", json!("http://127.0.0.1:9/v1")),
        ("sync.allow_remotes", json!(["10.0.0.5:5432"])),
    ] {
        let _ = writer.config_set(key, value, clio_config::ConfigScope::Deployment);
    }
    let mut runtime = clio_config::Runtime::with_env_and_deployment_file(&|_| None, &path);
    runtime
        .load_file_json(r#"{"sync":{"allow_remotes":["10.0.0.5:5432"]}}"#)
        .expect("config file layer");
    assert_eq!(
        super::saved_paths_outside_operator_layers(&runtime),
        ["extract.url"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another path, and another scope, pass the rule untouched.
#[test]
fn the_rule_reads_only_a_deployment_set_of_the_allowlist() {
    for (path, scope) in [
        ("provider.allow_hosts", clio_config::ConfigScope::Session),
        ("provider.allow_hosts", clio_config::ConfigScope::Profile),
        ("log.level", clio_config::ConfigScope::Deployment),
    ] {
        assert!(super::refuse_saved_allow_hosts(path, scope).is_ok());
    }
}
