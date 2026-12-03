// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the delegate runner for the `OpenCode` harness: the install
//! and uninstall scenarios, the `protocol` key Clio sets on its entry, and the
//! direct edit that removes the entry while keeping every comment in the config.
//!
//! ## Owns
//! - The `OpenCode` install and uninstall scenarios and their read-back checks
//! - The `protocol` key on Clio's entry after an install and a reinstall
//! - The `OpenCode` direct-edit uninstall cases through the delegate runner
//!
//! ## Does not own
//! - The shared stubs and fixtures
//!   (`agent_harness_delegate_test_support_tests`)
//! - The Codex, Antigravity, and Hermes scenarios
//!   (`agent_harness_delegate_harness_tests`)
//! - The delegate implementation under test (`agent_harness_delegate`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::test_support_tests::{Fixture, expected_args, record_named};
use super::*;
use crate::agent_harness::{HarnessRecord, SERVER_NAME};
use crate::agent_harness_delegate_read::{Entry, read_entry};
use std::fs;

/// The clio entry as the read-back judges it, so `protocol` is checked on the
/// same value the delegate runner reads.
fn read_clio_entry(record: &HarnessRecord, fixture: &Fixture) -> serde_json::Value {
    match read_entry(
        record,
        &fixture.config_path(record),
        SERVER_NAME,
        Some(&fixture.exe()),
    )
    .expect("the config reads")
    {
        Some(Entry::Json(value)) => value,
        other => panic!("expected a JSON entry, got {other:?}"),
    }
}

/// An `OpenCode` config with a comment at each level and Clio registered under
/// `mcp.servers`, so a rewrite that drops comments shows up.
#[cfg(unix)]
fn commented_opencode_config(exe: &std::path::Path) -> String {
    let command = serde_json::to_string(&exe.to_string_lossy()).expect("a path serializes");
    format!(
        "// top comment\n{{\n  // mcp comment\n  \"mcp\": {{\n    \"servers\": {{\n      // clio comment\n      \"clio\": {{\n        \"type\": \"stdio\",\n        \"command\": {command},\n        \"args\": [\"mcp\", \"stdio\"]\n      }},\n      \"other\": {{ \"type\": \"stdio\", \"command\": \"other\", \"args\": [\"serve\"] }}\n    }}\n  }}\n}}\n"
    )
}

#[test]
fn opencode_install_without_the_binary_refuses_with_the_snippet() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-absent");
    let err = install(opencode, SERVER_NAME, &fixture.exe(), &fixture.empty_env())
        .expect_err("a missing opencode must refuse");
    let DelegateError::BinaryMissing {
        binary,
        manual_snippet,
    } = err
    else {
        panic!("expected BinaryMissing, got {err:?}")
    };
    assert_eq!(binary, "opencode");
    assert_eq!(
        manual_snippet,
        opencode.manual_snippet(SERVER_NAME, &fixture.exe())
    );
}

#[cfg(unix)]
#[test]
fn opencode_install_writes_and_verifies_the_v2_entry() {
    let opencode = record_named("opencode");
    let mut fixture = Fixture::new("opencode-install");
    let env = fixture
        .stub_env_vendor_for(opencode, false)
        .expect("the stub needs a directory that permits exec");
    let message = install(opencode, SERVER_NAME, &fixture.exe(), &env)
        .expect("the stub wrote the mcp.servers entry the read-back accepts");
    assert_eq!(message, "installed");
    assert_eq!(
        fixture.recorded_args(),
        expected_args(&opencode.add_argv(SERVER_NAME, &fixture.exe()))
    );
}

#[cfg(unix)]
#[test]
fn opencode_install_sets_protocol_auto_on_the_clio_entry() {
    let opencode = record_named("opencode");
    let mut fixture = Fixture::new("opencode-protocol");
    let env = fixture
        .stub_env_vendor_for(opencode, false)
        .expect("the stub needs a directory that permits exec");
    install(opencode, SERVER_NAME, &fixture.exe(), &env)
        .expect("the stub wrote the entry and the protocol key is set");
    let entry = read_clio_entry(opencode, &fixture);
    assert_eq!(entry["protocol"], "auto", "{entry}");
}

#[cfg(unix)]
#[test]
fn opencode_reinstall_sets_protocol_auto_when_the_vendor_refuses_the_duplicate() {
    let opencode = record_named("opencode");
    let mut fixture = Fixture::new("opencode-reinstall");
    let original = serde_json::json!({"mcp": {"servers": {"clio": {
        "type": "stdio",
        "command": fixture.exe().to_string_lossy(),
        "args": ["mcp", "stdio"],
    }}}});
    fixture.write_raw(opencode, &original.to_string());
    let env = fixture
        .stub_env_for(opencode, 1)
        .expect("the stub needs a directory that permits exec");
    let message = install(opencode, SERVER_NAME, &fixture.exe(), &env)
        .expect("the entry already points at this executable");
    assert_eq!(message, "already installed");
    let entry = read_clio_entry(opencode, &fixture);
    assert_eq!(entry["protocol"], "auto", "{entry}");
}

#[cfg(unix)]
#[test]
fn opencode_install_keeps_every_comment_in_a_commented_config() {
    let opencode = record_named("opencode");
    let mut fixture = Fixture::new("opencode-comments");
    let path = fixture.write_raw(opencode, &commented_opencode_config(&fixture.exe()));
    let env = fixture
        .stub_env_for(opencode, 1)
        .expect("the stub needs a directory that permits exec");
    install(opencode, SERVER_NAME, &fixture.exe(), &env)
        .expect("the commented entry verifies after the protocol edit");
    let text = fs::read_to_string(&path).expect("the config can be read");
    for comment in ["// top comment", "// mcp comment", "// clio comment"] {
        assert!(text.contains(comment), "{comment} must survive: {text}");
    }
    let entry = read_clio_entry(opencode, &fixture);
    assert_eq!(entry["protocol"], "auto", "{entry}");
}

#[test]
fn opencode_uninstall_keeps_comments_in_a_commented_config() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-uninstall-comments");
    let path = fixture.write_raw(opencode, &commented_opencode_config(&fixture.exe()));
    uninstall(opencode, SERVER_NAME, &fixture.empty_env())
        .expect("the direct edit removes Clio's entry from a commented config");
    let text = fs::read_to_string(&path).expect("the config can be read");
    assert!(!text.contains("\"clio\""), "Clio's entry is gone: {text}");
    for kept in ["// top comment", "// mcp comment", "\"other\""] {
        assert!(text.contains(kept), "{kept} must survive: {text}");
    }
}

#[test]
fn opencode_uninstall_removes_only_clios_entry() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-uninstall");
    let foreign = serde_json::json!({"type": "stdio", "command": "other", "args": ["serve"]});
    let original = serde_json::json!({
        "mcp": { "servers": {
            "clio": { "type": "stdio", "command": fixture.exe().to_string_lossy(), "args": ["mcp", "stdio"] },
            "other": foreign,
        }}
    });
    let path = fixture.write_raw(opencode, &original.to_string());

    let message = uninstall(opencode, SERVER_NAME, &fixture.empty_env())
        .expect("the direct edit removes Clio's entry");
    assert!(
        message.starts_with("removed (backup: "),
        "the success message names the backup: {message}"
    );
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("the edited file can be read"))
            .expect("the edited file is valid JSON");
    assert!(
        after["mcp"]["servers"].get("clio").is_none(),
        "Clio's entry must be gone: {after}"
    );
    assert_eq!(
        after["mcp"]["servers"]["other"], foreign,
        "the foreign server must keep its parsed value"
    );
}

#[test]
fn opencode_uninstall_message_names_the_backup_file() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-backup-named");
    let original = serde_json::json!({
        "mcp": { "servers": {
            "clio": { "type": "stdio", "command": fixture.exe().to_string_lossy(), "args": ["mcp", "stdio"] },
        }}
    });
    fixture.write_raw(opencode, &original.to_string());

    let message = uninstall(opencode, SERVER_NAME, &fixture.empty_env())
        .expect("the direct edit removes Clio's entry");
    let backups = fixture.backup_siblings(opencode);
    assert_eq!(backups.len(), 1, "exactly one backup is made");
    assert!(
        message.contains(&backups[0].display().to_string()),
        "the success message must name the backup path: {message}"
    );
}

#[test]
fn opencode_uninstall_refuses_an_unparseable_config_byte_identical() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-unparseable");
    let raw = "{ \"mcp\": { \"servers\": ";
    let path = fixture.write_raw(opencode, raw);

    let err = uninstall(opencode, SERVER_NAME, &fixture.empty_env())
        .expect_err("an unparseable config is refused");
    let DelegateError::VerificationFailed { detail } = err else {
        panic!("expected VerificationFailed, got {err:?}")
    };
    assert!(
        detail.contains(&path.display().to_string()),
        "the refusal names the file: {detail}"
    );
    assert!(
        detail.contains("remove the entry by hand"),
        "the refusal tells the user what to do: {detail}"
    );
    assert_eq!(
        fs::read(&path).expect("the file can be read"),
        raw.as_bytes(),
        "the bytes must not change"
    );
}

#[test]
fn opencode_uninstall_without_clio_is_a_clear_no_op() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("opencode-no-entry");
    let original = serde_json::json!({"mcp": {"servers": {"other": {"command": "other"}}}});
    let path = fixture.write_raw(opencode, &original.to_string());
    let before = fs::read(&path).expect("the file can be read");

    let message = uninstall(opencode, SERVER_NAME, &fixture.empty_env())
        .expect("a parseable file without Clio is not an error");
    assert_eq!(message, "nothing to remove");
    assert_eq!(
        fs::read(&path).expect("the file can be read"),
        before,
        "a no-op must not rewrite the file"
    );
    assert!(
        fixture.backup_siblings(opencode).is_empty(),
        "a no-op must not make a backup"
    );
}
