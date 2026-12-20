// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for tests of the `config_get` / `config_set` tool
//! handlers on `Runtime`.
//!
//! ## Owns
//! - `config_get` / `config_set` behavior under test for `config::config_ops`
//!
//! ## Does not own
//! - Production `config_get` / `config_set` handlers under test
//! - Overlay merge order, validation rules, or profile/ranking handlers
//!
//! ## Boundary
//!
//! Changes to what `config_get` / `config_set` return should normally update
//! tests here. Changes to merge order or validation rules should not.
//!
//! Keep this module focused on `config_get` / `config_set` handler tests.

use super::*;
use crate::context::BankDefaultPolicy;
use serde_json::json;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Regression for #1023: a deployment-scope set saved the overlay this
/// process loaded at open, so a concurrent edit of another path by another
/// process came back. The set now changes only its own path in the file as it
/// is on disk.
#[test]
fn a_deployment_set_keeps_a_concurrent_edit_of_another_path() {
    let dir = tmp("deploy-concurrent");
    let path = dir.join("deployment.json");
    let mut first = Runtime::with_env_and_deployment_file(&|_| None, &path);
    let _ = first.config_set(
        "provider.allow_hosts",
        json!(["internal.example.com", "revoked.example.com"]),
        ConfigScope::Deployment,
    );
    // A running server loads the file with both hosts.
    let mut server = Runtime::with_env_and_deployment_file(&|_| None, &path);
    assert_eq!(
        server.deployment_field("provider.allow_hosts"),
        Some(&json!(["internal.example.com", "revoked.example.com"]))
    );
    // Another process narrows the list.
    let mut operator = Runtime::with_env_and_deployment_file(&|_| None, &path);
    let _ = operator.config_set(
        "provider.allow_hosts",
        json!(["internal.example.com"]),
        ConfigScope::Deployment,
    );
    // The server then sets another path at deployment scope.
    let _ = server.config_set("log.level", json!("debug"), ConfigScope::Deployment);
    let saved = Runtime::with_env_and_deployment_file(&|_| None, &path);
    assert_eq!(
        saved.deployment_field("provider.allow_hosts"),
        Some(&json!(["internal.example.com"])),
        "the revoked host came back"
    );
    assert_eq!(saved.deployment_field("log.level"), Some(&json!("debug")));
    let _ = std::fs::remove_dir_all(&dir);
}

fn tmp(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    std::env::temp_dir().join(format!("am-{name}-{n}"))
}

#[test]
fn config_get_masks_secrets_from_file() {
    let mut rt = Runtime::with_env(&|_| None);
    rt.load_file_json(r#"{"credentials":{"api_key":"sk-ABCDEFG1234"}}"#)
        .expect("load");
    let ToolResult::Ok { data, .. } = rt.config_get(Some("credentials.api_key")) else {
        panic!("expected ok");
    };
    assert_eq!(data.value, json!("[REDACTED]"));
}

#[test]
fn config_get_returns_the_masked_tree_for_no_path() {
    let mut rt = Runtime::with_env(&|_| None);
    rt.load_file_json(r#"{"credentials":{"api_key":"sk-ABCDEFG1234"}}"#)
        .expect("load");
    let ToolResult::Ok { data, .. } = rt.config_get(None) else {
        panic!("expected whole tree");
    };
    assert_eq!(data.path, "");
    assert!(data.active_profile.is_none());
    // The whole tree is masked, not only the pointer a caller named.
    assert!(!data.value.to_string().contains("sk-ABCDEFG1234"));
    // An empty path string is the same request as no path at all.
    let ToolResult::Ok { data: empty, .. } = rt.config_get(Some("")) else {
        panic!("expected whole tree");
    };
    assert_eq!(empty.value, data.value);
}

#[test]
fn config_get_returns_count_numbers_and_keeps_field_names() {
    let mut rt = Runtime::with_env(&|_| None);
    rt.load_file_json(
        r#"{
            "history": {"lesson_max_tokens": 32000},
            "injection": {"budget_tokens": 2048},
            "credentials": {"api_key": "sk-ABCDEFG1234"},
            "author": "Ada"
        }"#,
    )
    .expect("load");
    // A pointer read of a count returns the number, not a mask.
    let ToolResult::Ok { data, .. } = rt.config_get(Some("history.lesson_max_tokens")) else {
        panic!("expected ok");
    };
    assert_eq!(data.value, json!(32000));

    let ToolResult::Ok { data: full, .. } = rt.config_get(None) else {
        panic!("expected whole tree");
    };
    let object = full.value.as_object().expect("masked view");
    for name in ["credentials", "author"] {
        assert!(object.contains_key(name), "{name} vanished: {full:?}");
    }
    assert!(
        object["history"].get("lesson_max_tokens").is_some(),
        "{full:?}"
    );
    assert!(
        object["injection"].get("budget_tokens").is_some(),
        "{full:?}"
    );
    assert_eq!(object["history"]["lesson_max_tokens"], json!(32000));
    assert_eq!(object["injection"]["budget_tokens"], json!(2048));
    assert_eq!(object["author"], json!("Ada"));
    assert_eq!(object["credentials"]["api_key"], json!("[REDACTED]"));
}

#[test]
fn config_get_masks_a_non_string_leaf_under_a_strong_secret_name() {
    let mut rt = Runtime::with_env(&|_| None);
    rt.load_file_json(r#"{"credentials":{"api_key":99887766}}"#)
        .expect("load");
    let ToolResult::Ok { data, .. } = rt.config_get(Some("credentials.api_key")) else {
        panic!("expected ok");
    };
    assert_eq!(data.value, json!("[REDACTED]"));
}

#[test]
fn config_get_unknown_path_is_an_error() {
    let rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } = rt.config_get(Some("missing.path")) else {
        panic!("expected err");
    };
    assert_eq!(code, ErrorCode::UnknownPath);
}

#[test]
fn config_set_session_scope_applies_and_masks_a_secret() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Ok { data, .. } =
        rt.config_set("log.level", json!("debug"), ConfigScope::Session)
    else {
        panic!("set log level");
    };
    assert_eq!(data.scope, "session");
    assert_eq!(rt.effective_raw()["log"]["level"], json!("debug"));
    // A secret path is masked in the echoed value, never returned raw.
    let ToolResult::Ok { data, .. } = rt.config_set(
        "credentials.api_key",
        json!("sk-ABCDEFG1234"),
        ConfigScope::Session,
    ) else {
        panic!("set secret");
    };
    assert_eq!(data.value, json!("[REDACTED]"));
}

#[test]
fn config_set_rejects_invalid_log_level() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } =
        rt.config_set("log.level", json!("loud"), ConfigScope::Session)
    else {
        panic!("expected err");
    };
    assert_eq!(code, ErrorCode::OutOfRange);
}

#[test]
fn config_set_rejects_gate_disable() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } = rt.config_set(
        "gates.admission_enabled",
        json!(false),
        ConfigScope::Session,
    ) else {
        panic!("expected err");
    };
    assert_eq!(code, ErrorCode::Forbidden);
}

#[test]
fn config_set_rejects_ranking_path() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } =
        rt.config_set("ranking.theta_admit", json!(0.1), ConfigScope::Session)
    else {
        panic!("expected err");
    };
    assert_eq!(code, ErrorCode::Forbidden);
}

#[test]
fn config_set_rejects_unknown_path() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } = rt.config_set("not.real", json!(1), ConfigScope::Session)
    else {
        panic!("expected err");
    };
    assert_eq!(code, ErrorCode::UnknownPath);
}

#[test]
fn config_set_cannot_reach_the_retention_store() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } = rt.config_set(
        "retention.banks.bank-a.verbosity",
        json!("selective"),
        ConfigScope::Session,
    ) else {
        panic!("expected forbidden");
    };
    assert_eq!(code, ErrorCode::Forbidden);
}

#[test]
fn config_set_profile_scope_requires_an_active_profile() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Err { code, .. } =
        rt.config_set("backend", json!("sqlite"), ConfigScope::Profile)
    else {
        panic!("need profile");
    };
    assert_eq!(code, ErrorCode::InvalidArgument);
    // With a profile applied the same set is accepted.
    let ToolResult::Ok { .. } = rt.config_profile_apply("coding_local") else {
        panic!("apply");
    };
    let ToolResult::Ok { data, .. } =
        rt.config_set("backend", json!("postgres"), ConfigScope::Profile)
    else {
        panic!("profile set");
    };
    assert_eq!(data.scope, "profile");
    assert_eq!(rt.effective_raw()["backend"], json!("postgres"));
}

#[test]
fn config_set_deployment_scope_persists_to_the_resolved_file() {
    let path = tmp("deploy-set.json");
    let mut rt = Runtime::with_env(&|_| None);
    rt.set_deployment_path(path.clone());
    let ToolResult::Ok { data, .. } =
        rt.config_set("backend", json!("postgres"), ConfigScope::Deployment)
    else {
        panic!("set");
    };
    assert_eq!(data.scope, "deployment");
    assert_eq!(rt.deployment_field("backend"), Some(&json!("postgres")));
    let written = std::fs::read_to_string(&path).expect("deployment file written");
    assert!(written.contains("postgres"), "{written}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn config_set_deployment_scope_reports_a_save_failure() {
    let dir = tmp("deploy-dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let mut rt = Runtime::with_env(&|_| None);
    rt.set_deployment_path(dir.clone());
    let ToolResult::Err { code, .. } =
        rt.config_set("backend", json!("postgres"), ConfigScope::Deployment)
    else {
        panic!("expected save err");
    };
    assert_eq!(code, ErrorCode::Internal);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_set_deployment_refusal_leaves_live_state_unchanged() {
    let dir = tmp("deploy-refuse");
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("deployment.json");
    std::fs::write(&path, "{ not json").expect("corrupt file");
    let mut rt = Runtime::with_env(&|_| None);
    rt.set_deployment_path(path.clone());
    let level = rt.effective_raw()["log"]["level"].clone();

    let ToolResult::Err { code, message, .. } =
        rt.config_set("backend", json!("postgres"), ConfigScope::Deployment)
    else {
        panic!("expected a refusal");
    };
    assert_eq!(code, ErrorCode::ConfigCorrupt);
    assert!(
        message.contains("deployment config parse error"),
        "the refusal names the parse failure: {message}"
    );
    assert_eq!(rt.deployment_field("backend"), None);

    let ToolResult::Err { .. } =
        rt.config_set("log.level", json!("debug"), ConfigScope::Deployment)
    else {
        panic!("expected a refusal");
    };
    assert_eq!(rt.effective_raw()["log"]["level"], level);

    let ToolResult::Err { .. } = rt.config_set(
        "bank.policy",
        json!({"kind": "fixed", "bank": "fb"}),
        ConfigScope::Deployment,
    ) else {
        panic!("expected a refusal");
    };
    assert!(matches!(rt.bank_policy, BankDefaultPolicy::Required));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "{ not json",
        "a refusal must not write the file"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_set_masks_an_endpoint_url_that_carries_credentials() {
    let mut rt = Runtime::with_env(&|_| None);
    let raw = "https://user:pw@host/v1";
    let ToolResult::Ok { data, .. } = rt.config_set("embed.url", json!(raw), ConfigScope::Session)
    else {
        panic!("set embed.url");
    };
    assert_eq!(data.value, json!("[REDACTED]"));
    // The stored value keeps the credentials so the endpoint stays usable.
    assert_eq!(rt.effective_raw()["embed"]["url"], json!(raw));
}

#[test]
fn config_set_masks_only_an_endpoint_url_that_carries_credentials() {
    let mut rt = Runtime::with_env(&|_| None);
    let clean = "https://host/v1";
    let ToolResult::Ok { data, .. } =
        rt.config_set("embed.url", json!(clean), ConfigScope::Session)
    else {
        panic!("set embed.url");
    };
    // A URL with no credentials keeps its own value, so a blanket mask fails here.
    assert_eq!(data.value, json!(clean));
    let raw = "https://user:pw@host/v1";
    let ToolResult::Ok { data, .. } = rt.config_set("embed.url", json!(raw), ConfigScope::Session)
    else {
        panic!("set embed.url");
    };
    // The same test still proves the credential check runs.
    assert_eq!(data.value, json!("[REDACTED]"));
    assert_eq!(rt.effective_raw()["embed"]["url"], json!(raw));
}

#[test]
fn config_set_updates_the_bank_policy() {
    let mut rt = Runtime::with_env(&|_| None);
    let ToolResult::Ok { .. } = rt.config_set(
        "bank.policy",
        json!({"kind": "fixed", "bank": "fb"}),
        ConfigScope::Session,
    ) else {
        panic!("set policy");
    };
    assert_eq!(
        rt.bank_policy,
        BankDefaultPolicy::Fixed { bank: "fb".into() }
    );
    assert_eq!(rt.effective_raw()["bank"]["policy"]["kind"], json!("fixed"));
}

#[test]
fn a_deployment_set_waits_for_another_save_and_keeps_its_change() {
    let dir = tmp("cfg-hold");
    let path = dir.join("deployment.json");
    let hold = crate::config::lock_deployment_file(&path).expect("hold");
    let writer = std::thread::spawn({
        let path = path.clone();
        move || {
            let mut rt = Runtime::with_env(&|_| None);
            rt.set_deployment_path(&path);
            matches!(
                rt.config_set("log.level", json!("debug"), ConfigScope::Deployment),
                ToolResult::Ok { .. }
            )
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !path.exists(),
        "the set reads only once the other save ends"
    );
    // The other save lands while the set waits.
    let mut other = crate::config::merge::Overlay::new();
    other.insert("rerank.provider".to_owned(), json!("cohere"));
    crate::config::persist::save_overlay_file(&path, &other).expect("other save");
    drop(hold);
    assert!(writer.join().expect("join"), "the set succeeds");
    let on_disk = crate::config::persist::load_overlay_file(&path).expect("load");
    assert_eq!(on_disk.get("log.level"), Some(&json!("debug")));
    assert_eq!(
        on_disk.get("rerank.provider"),
        Some(&json!("cohere")),
        "the other save is kept"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
