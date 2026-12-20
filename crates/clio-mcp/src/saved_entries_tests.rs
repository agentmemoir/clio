// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which deployment-file entries are named at MCP start.
//!
//! ## Owns
//! - Behavior coverage for `saved_hosts_outside_operator_layers` and
//!   `saved_paths_outside_operator_layers`
//!
//! ## Does not own
//! - The refusal of a new save (`provider_destination_saved_tests`,
//!   `config_tools_saved_tests`)
//!
//! ## Boundary
//!
//! These tests break when the start notice's selection changes; they never
//! change it.

use serde_json::json;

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
    // Naming an entry changes no trust: the saved host is still allowed.
    assert!(super::allow_hosts_at_open(&runtime).contains(&"saved.example.com".to_owned()));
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
    let _ = super::allow_hosts_at_open(&runtime);
    let _ = std::fs::remove_dir_all(&dir);
}
