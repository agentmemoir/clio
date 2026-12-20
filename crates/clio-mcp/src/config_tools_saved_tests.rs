// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the refusal of an MCP deployment-scope `config_set` that
//! would save a path deciding where the server connects or what it trusts.
//!
//! ## Owns
//! - Behavior coverage for `refuse_saved_destination` through the
//!   `config_set` tool
//!
//! ## Does not own
//! - The provider allowlist rule (`provider_destination_saved_tests`)
//! - The rest of the config surface (`config_tools_tests`)
//!
//! ## Boundary
//!
//! These tests break when the saved-destination rule changes; they never
//! change it.
//!
//! Keep this module focused on the saved-destination rule.

use crate::runtime::{McpOpenOptions, McpState};
use clio_config::ConfigScope;
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};
use std::sync::Arc;

fn state() -> Arc<McpState> {
    McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state")
}

fn set(state: &McpState, path: &str, value: &Value, scope: &str) -> Result<Value, AmError> {
    let args = json!({ "path": path, "value": value, "scope": scope });
    super::dispatch_write(state, "config_set", &args)
}

/// Regression for #1022: an MCP deployment-scope set saved a sync remote, an
/// endpoint URL, a store location or a sync trust root to the deployment
/// file, and after a restart the file gave it operator authority. Each set is
/// now refused before the runtime changes anything.
#[test]
fn a_deployment_set_of_a_destination_path_is_refused_and_changes_nothing() {
    let state = state();
    for (path, value) in [
        ("sync.allow_remotes", json!(["10.0.0.5:5432"])),
        ("extract.url", json!("http://127.0.0.1:9/v1")),
        ("embed.url", json!("http://127.0.0.1:9")),
        ("rerank.url", json!("http://127.0.0.1:9")),
        (
            "store.database_url",
            json!("postgres://db.example.com/clio"),
        ),
        ("store.sqlite_path", json!("/var/tmp/other.db")),
        ("sync.tls_ca", json!("/var/tmp/ca.pem")),
        ("sync.tls_cert", json!("/var/tmp/cert.pem")),
        ("sync.tls_key", json!("/var/tmp/key.pem")),
        ("sync.allow_public_bind", json!(true)),
        ("sync.trust_erasure_carriers", json!(true)),
        ("sync.max_envelope_skew_secs", json!(0)),
    ] {
        let err = set(&state, path, &value, "deployment").expect_err(path);
        assert_eq!(err.code, ErrorCode::Forbidden, "{path}: {err:?}");
        assert!(err.message.contains(path), "{}", err.message);
        let rt = state.config.lock().expect("config");
        assert!(rt.deployment_field(path).is_none(), "{path} was saved");
    }
}

/// Every other path and every other scope pass the rule.
#[test]
fn the_rule_reads_only_a_deployment_set_of_a_listed_path() {
    for (path, scope) in [
        ("sync.allow_remotes", ConfigScope::Session),
        ("embed.url", ConfigScope::Profile),
        ("log.level", ConfigScope::Deployment),
        ("credentials.embed_api_key", ConfigScope::Deployment),
    ] {
        assert!(
            super::refuse_saved_destination(path, scope).is_ok(),
            "{path}"
        );
    }
}
