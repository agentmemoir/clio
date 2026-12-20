// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests for the `OpenCode` pointer: the paragraph file, the `instructions` entry,
//! and the refusals that leave every file unchanged.
//!
//! ## Owns
//! - Install adds the paragraph path once and keeps the other elements, keys, and comments
//! - Uninstall removes only Clio's exact path, keeps the array, and deletes the paragraph file
//! - Invalid JSONC, a non-array `instructions`, a missing config, and an unknown home write nothing
//! - Other harnesses have no pointer, and the delegate's install and uninstall run it
//!
//! ## Does not own
//! - The shared fixture (`agent_harness_delegate_test_support_tests`)
//! - The pointer implementation (`agent_harness_delegate_opencode`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::agent_harness::SERVER_NAME;
use crate::agent_harness_delegate::test_support_tests::{Fixture, record_named};
use serde_json::{Value, json};
use std::fs;

/// The Clio config directory that the fixture's environments use.
fn clio_config_dir(fixture: &Fixture) -> PathBuf {
    fixture.root.join("clio-config")
}

/// The paragraph file that the fixture's Clio config directory holds.
fn paragraph_of(fixture: &Fixture) -> PathBuf {
    clio_config_dir(fixture).join(PARAGRAPH_FILE)
}

/// The config as parsed JSON. Only for a config written without comments.
fn json_of(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("the config reads");
    serde_json::from_str(&text).expect("the config is JSON")
}

/// The detail of a refusal from the pointer step. Panics when the step did not refuse.
fn refusal(result: Result<(), DelegateError>) -> String {
    match result.expect_err("the pointer step must refuse") {
        DelegateError::VerificationFailed { detail } => detail,
        other => panic!("expected a verification refusal, got {other:?}"),
    }
}

#[test]
fn install_adds_the_paragraph_path_once_and_writes_the_paragraph() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-install");
    let config = fixture.write_raw(opencode, "{\n  \"mcp\": {}\n}\n");
    let env = fixture.empty_env();
    install_pointer(opencode, &env).expect("install adds the entry");
    install_pointer(opencode, &env).expect("a second install is accepted");
    let paragraph = paragraph_of(&fixture);
    assert_eq!(
        json_of(&config)["instructions"],
        json!([paragraph.to_string_lossy()])
    );
    let text = fs::read_to_string(&paragraph).expect("the paragraph file is written");
    assert!(text.starts_with("Clio is the memory provider."), "{text}");
    let skills = fixture.root.join("home").join(PORTABLE_SKILL_ROOT);
    assert!(
        text.contains(&format!("{}/clio-recall/SKILL.md", skills.display())),
        "{text}"
    );
}

#[test]
fn install_keeps_other_elements_keys_and_comments() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-keeps");
    let config = fixture.write_raw(
        opencode,
        "// top comment\n{\n  // theme note\n  \"theme\": \"dark\",\n  \"instructions\": [\"AGENTS.md\" /* user file */]\n}\n",
    );
    install_pointer(opencode, &fixture.empty_env()).expect("install keeps the other entries");
    let text = fs::read_to_string(&config).expect("the config reads");
    for kept in [
        "// top comment",
        "// theme note",
        "\"theme\": \"dark\"",
        "/* user file */",
    ] {
        assert!(text.contains(kept), "{kept} is kept: {text}");
    }
    let user = text
        .find("\"AGENTS.md\"")
        .expect("the user element is kept");
    let added = text
        .find(paragraph_of(&fixture).to_string_lossy().as_ref())
        .expect("the paragraph path is added");
    assert!(
        user < added,
        "the new element follows the user element: {text}"
    );
}

#[test]
fn uninstall_removes_only_clios_path_and_the_paragraph_file() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-uninstall");
    let paragraph = paragraph_of(&fixture);
    let config = fixture.write_raw(
        opencode,
        &format!(
            "// keep me\n{{\n  \"instructions\": [\"AGENTS.md\", {}, \"other.md\"]\n}}\n",
            json!(paragraph.to_string_lossy())
        ),
    );
    fs::create_dir_all(clio_config_dir(&fixture)).expect("the Clio config directory is created");
    fs::write(&paragraph, "stale").expect("the paragraph file is written");
    uninstall_pointer(opencode, &fixture.empty_env()).expect("uninstall removes the entry");
    let text = fs::read_to_string(&config).expect("the config reads");
    assert!(text.contains("// keep me"), "{text}");
    assert!(
        text.contains("\"AGENTS.md\"") && text.contains("\"other.md\""),
        "{text}"
    );
    assert!(
        !text.contains(paragraph.to_string_lossy().as_ref()),
        "{text}"
    );
    assert!(!paragraph.exists(), "the paragraph file is removed");
}

#[test]
fn uninstall_leaves_an_empty_instructions_array_in_place() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-empty");
    let paragraph = paragraph_of(&fixture);
    let config = fixture.write_raw(
        opencode,
        &format!(
            "{{\"instructions\": [{}]}}",
            json!(paragraph.to_string_lossy())
        ),
    );
    uninstall_pointer(opencode, &fixture.empty_env()).expect("uninstall removes the entry");
    assert_eq!(json_of(&config)["instructions"], json!([]));
}

#[test]
fn uninstall_without_the_path_leaves_the_config_byte_identical() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-untouched");
    let text = "// note\n{\n  \"instructions\": [\"AGENTS.md\"]\n}\n";
    let config = fixture.write_raw(opencode, text);
    uninstall_pointer(opencode, &fixture.empty_env()).expect("uninstall with no entry succeeds");
    assert_eq!(fs::read_to_string(&config).expect("the config reads"), text);
}

#[test]
fn uninstall_without_a_config_succeeds() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-no-config");
    uninstall_pointer(opencode, &fixture.empty_env()).expect("there is nothing to remove");
    assert!(!fixture.config_path(opencode).exists());
}

#[test]
fn invalid_jsonc_is_refused_and_nothing_is_written() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-invalid");
    let text = "{\n  \"mcp\": {\n";
    let config = fixture.write_raw(opencode, text);
    let env = fixture.empty_env();
    let detail = refusal(check_pointer(opencode, &env));
    assert!(detail.contains("not valid JSON"), "{detail}");
    refusal(install_pointer(opencode, &env));
    assert_eq!(fs::read_to_string(&config).expect("the config reads"), text);
    assert!(
        !paragraph_of(&fixture).exists(),
        "no paragraph file is written"
    );
}

#[test]
fn an_instructions_value_that_is_not_an_array_is_refused() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-not-array");
    let text = "{\n  \"instructions\": \"AGENTS.md\"\n}\n";
    let config = fixture.write_raw(opencode, text);
    let detail = refusal(install_pointer(opencode, &fixture.empty_env()));
    assert!(detail.contains("is not a JSON array"), "{detail}");
    assert_eq!(fs::read_to_string(&config).expect("the config reads"), text);
    assert!(
        !paragraph_of(&fixture).exists(),
        "no paragraph file is written"
    );
}

#[test]
fn install_refuses_a_missing_config_and_writes_nothing() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-missing");
    let detail = refusal(install_pointer(opencode, &fixture.empty_env()));
    assert!(detail.contains("does not exist"), "{detail}");
    assert!(
        !paragraph_of(&fixture).exists(),
        "no paragraph file is written"
    );
}

#[test]
fn an_unknown_home_or_config_directory_refuses_before_any_write() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-unknown");
    let no_home = DelegateEnv::with(|_| Vec::new(), PathBuf::new(), clio_config_dir(&fixture));
    let detail = refusal(install_pointer(opencode, &no_home));
    assert!(detail.contains("set HOME"), "{detail}");
    let no_clio_dir = DelegateEnv::with(|_| Vec::new(), fixture.root.join("home"), PathBuf::new());
    refusal(check_pointer(opencode, &no_clio_dir));
    assert!(!clio_config_dir(&fixture).exists(), "nothing is created");
}

#[test]
fn other_harnesses_have_no_pointer() {
    let claude = record_named("claude");
    let fixture = Fixture::new("pointer-other");
    let env = fixture.empty_env();
    check_pointer(claude, &env).expect("claude has no pointer to check");
    install_pointer(claude, &env).expect("claude has no pointer to install");
    uninstall_pointer(claude, &env).expect("claude has no pointer to remove");
    assert!(!paragraph_of(&fixture).exists());
}

#[cfg(unix)]
#[test]
fn the_delegate_install_and_uninstall_run_the_pointer() {
    let opencode = record_named("opencode");
    let mut fixture = Fixture::new("pointer-wiring");
    let env = fixture
        .stub_env_vendor_for(opencode, false)
        .expect("a stub can run here");
    let paragraph = paragraph_of(&fixture);
    let config = fixture.config_path(opencode);
    assert_eq!(
        crate::agent_harness_delegate::install(opencode, SERVER_NAME, &fixture.exe(), &env),
        Ok("installed".to_owned())
    );
    assert!(paragraph.exists(), "the install writes the paragraph file");
    assert_eq!(
        json_of(&config)["instructions"],
        json!([paragraph.to_string_lossy()])
    );
    let message = crate::agent_harness_delegate::uninstall(opencode, SERVER_NAME, &env)
        .expect("the uninstall removes the registration");
    assert!(message.starts_with("removed"), "{message}");
    assert!(
        !paragraph.exists(),
        "the uninstall removes the paragraph file"
    );
    assert_eq!(json_of(&config)["instructions"], json!([]));
}

/// #1028: a link at the Clio config directory is refused, and nothing is
/// written through it.
#[cfg(unix)]
#[test]
fn a_linked_clio_config_directory_is_refused_and_its_target_stays_empty() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-linked-dir");
    let text = "{\n  \"mcp\": {}\n}\n";
    let config = fixture.write_raw(opencode, text);
    let victim = fixture.root.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    std::os::unix::fs::symlink(&victim, clio_config_dir(&fixture)).expect("plant the link");

    assert!(install_pointer(opencode, &fixture.empty_env()).is_err());

    assert_eq!(fs::read_dir(&victim).expect("read the victim").count(), 0);
    assert_eq!(fs::read_to_string(&config).expect("the config reads"), text);
}

/// #1028: the preflight refuses a linked Clio config directory before the
/// vendor command registers anything.
#[test]
fn the_check_refuses_a_linked_clio_config_directory() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-linked-check");
    fixture.write_raw(opencode, "{\n  \"mcp\": {}\n}\n");
    let victim = fixture.root.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    std::os::unix::fs::symlink(&victim, clio_config_dir(&fixture)).expect("plant the link");

    assert!(check_pointer(opencode, &fixture.empty_env()).is_err());
}

/// #1028: uninstall removes the paragraph through the held Clio config
/// directory, so a link there removes nothing in its target.
#[test]
fn uninstall_through_a_linked_clio_config_directory_removes_nothing() {
    let opencode = record_named("opencode");
    let fixture = Fixture::new("pointer-linked-uninstall");
    fixture.write_raw(opencode, "{\n  \"mcp\": {}\n}\n");
    let victim = fixture.root.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    let planted = victim.join("opencode-instructions.md");
    fs::write(&planted, b"keep").expect("write the victim file");
    std::os::unix::fs::symlink(&victim, clio_config_dir(&fixture)).expect("plant the link");

    assert!(uninstall_pointer(opencode, &fixture.empty_env()).is_err());

    assert_eq!(fs::read(&planted).expect("the victim file stays"), b"keep");
}
