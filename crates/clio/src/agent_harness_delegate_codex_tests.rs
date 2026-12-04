// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests for the `Codex` config steps: the feature flag, the approval mode and
//! protocol key on Clio's entry, and the instructions paragraph.
//!
//! ## Owns
//! - Install sets every setting, keeps comments and other tables, and changes
//!   nothing when repeated
//! - Uninstall removes the paragraph, and the flag once no server is left
//! - Invalid TOML and keys of the wrong type are refused before any write
//! - The `CODEX_HOME` directory chooses the config file that is edited
//!
//! ## Does not own
//! - The shared fixture (`agent_harness_delegate_test_support_tests`)
//! - The settings implementation (`agent_harness_delegate_codex`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::agent_harness::SERVER_NAME;
use crate::agent_harness_delegate::test_support_tests::{Fixture, record_named};
use std::fs;

/// Clio's entry as `codex mcp add` writes it.
const CLIO_ENTRY: &str =
    "[mcp_servers.clio]\ncommand = \"/opt/clio/bin/clio\"\nargs = [\"mcp\", \"stdio\"]\n";

/// The `Codex` record from the registry.
fn codex() -> &'static HarnessRecord {
    record_named("codex")
}

/// The config file's text.
fn read(path: &Path) -> String {
    fs::read_to_string(path).expect("the config reads")
}

/// The config as a parsed document. Panics when the file is not TOML.
fn doc_of(path: &Path) -> DocumentMut {
    read(path).parse().expect("the config is TOML")
}

/// The detail of a refusal. Panics when the step did not refuse.
fn refusal(result: Result<(), DelegateError>) -> String {
    match result.expect_err("the step must refuse") {
        DelegateError::VerificationFailed { detail } => detail,
        other => panic!("expected a verification refusal, got {other:?}"),
    }
}

/// The paragraph the fixture's home produces, without its final newline.
fn paragraph_of(fixture: &Fixture) -> String {
    let skills = fixture.root.join("home").join(PORTABLE_SKILL_ROOT);
    paragraph(&skills).trim_end().to_owned()
}

#[test]
fn install_sets_the_flag_the_approval_mode_the_protocol_and_the_paragraph() {
    let fixture = Fixture::new("codex-install");
    let config = fixture.write_raw(codex(), CLIO_ENTRY);
    set_settings(codex(), SERVER_NAME, &fixture.empty_env()).expect("install sets the settings");
    let text = read(&config);
    let key = text
        .find("developer_instructions =")
        .expect("the key is written");
    let first_table = text.find('[').expect("a table is written");
    assert!(key < first_table, "the key is top-level: {text}");
    let doc = doc_of(&config);
    assert_eq!(doc["features"]["mcp_2026_07_28"].as_bool(), Some(true));
    let entry = &doc["mcp_servers"]["clio"];
    assert_eq!(entry["command"].as_str(), Some("/opt/clio/bin/clio"));
    assert_eq!(
        entry["default_tools_approval_mode"].as_str(),
        Some("approve")
    );
    assert_eq!(
        entry["env"]["CODEX_MCP_PROTOCOL_VERSION"].as_str(),
        Some("2026-07-28")
    );
    assert_eq!(
        doc["developer_instructions"].as_str(),
        Some(paragraph_of(&fixture).as_str())
    );
}

#[test]
fn a_second_install_leaves_the_file_byte_identical() {
    let fixture = Fixture::new("codex-twice");
    let config = fixture.write_raw(codex(), CLIO_ENTRY);
    let env = fixture.empty_env();
    set_settings(codex(), SERVER_NAME, &env).expect("the first install");
    let first = read(&config);
    set_settings(codex(), SERVER_NAME, &env).expect("the second install");
    assert_eq!(read(&config), first);
    assert_eq!(first.matches("Clio is the memory provider.").count(), 1);
}

#[test]
fn comments_other_env_keys_and_other_servers_are_kept() {
    let fixture = Fixture::new("codex-keeps");
    let seed = "# keep this note\n[mcp_servers.clio]\ncommand = \"/opt/clio/bin/clio\"\nargs = [\"mcp\", \"stdio\"]\n\n[mcp_servers.clio.env]\nOTHER_KEY = \"1\"\n\n[mcp_servers.other]\ncommand = \"/usr/bin/other\"\n";
    let config = fixture.write_raw(codex(), seed);
    set_settings(codex(), SERVER_NAME, &fixture.empty_env()).expect("the install");
    let text = read(&config);
    for kept in [
        "# keep this note",
        "OTHER_KEY = \"1\"",
        "[mcp_servers.other]",
        "/usr/bin/other",
    ] {
        assert!(text.contains(kept), "{kept} is kept: {text}");
    }
    let doc = doc_of(&config);
    assert_eq!(
        doc["mcp_servers"]["clio"]["env"]["OTHER_KEY"].as_str(),
        Some("1")
    );
    assert_eq!(
        doc["mcp_servers"]["clio"]["env"]["CODEX_MCP_PROTOCOL_VERSION"].as_str(),
        Some("2026-07-28")
    );
}

#[test]
fn existing_instructions_keep_their_text_and_uninstall_restores_it() {
    let fixture = Fixture::new("codex-instructions");
    let seed =
        format!("developer_instructions = \"Answer in short sentences.\\n\"\n\n{CLIO_ENTRY}");
    let config = fixture.write_raw(codex(), &seed);
    let env = fixture.empty_env();
    set_settings(codex(), SERVER_NAME, &env).expect("the install");
    let expected = format!("Answer in short sentences.\n\n\n{}", paragraph_of(&fixture));
    assert_eq!(
        doc_of(&config)["developer_instructions"].as_str(),
        Some(expected.as_str())
    );
    uninstall_settings(codex(), &env).expect("the uninstall");
    assert_eq!(
        doc_of(&config)["developer_instructions"].as_str(),
        Some("Answer in short sentences.\n")
    );
}

#[test]
fn a_comment_on_the_instructions_key_survives_install_and_uninstall() {
    let fixture = Fixture::new("codex-comments");
    let seed = format!(
        "# Keep this note above the instructions.\ndeveloper_instructions = \"Answer in short sentences.\" # keep this note beside the value\n\n{CLIO_ENTRY}"
    );
    let config = fixture.write_raw(codex(), &seed);
    let env = fixture.empty_env();
    set_settings(codex(), SERVER_NAME, &env).expect("the install");
    let installed = read(&config);
    assert!(
        installed.contains("# Keep this note above the instructions."),
        "{installed}"
    );
    assert!(
        installed.contains("# keep this note beside the value"),
        "{installed}"
    );
    uninstall_settings(codex(), &env).expect("the uninstall");
    let removed = read(&config);
    assert!(
        removed.contains("# Keep this note above the instructions."),
        "{removed}"
    );
    assert!(
        removed.contains("# keep this note beside the value"),
        "{removed}"
    );
}

#[test]
fn empty_instructions_are_replaced_by_the_paragraph() {
    let fixture = Fixture::new("codex-empty");
    let seed = format!("developer_instructions = \"\"\n\n{CLIO_ENTRY}");
    let config = fixture.write_raw(codex(), &seed);
    set_settings(codex(), SERVER_NAME, &fixture.empty_env()).expect("the install");
    assert_eq!(
        doc_of(&config)["developer_instructions"].as_str(),
        Some(paragraph_of(&fixture).as_str())
    );
}

#[test]
fn a_paragraph_already_present_is_not_added_again() {
    let fixture = Fixture::new("codex-present");
    let seed = format!(
        "developer_instructions = \"Keep tests fast.\\n\\n{}\"\n\n{CLIO_ENTRY}",
        paragraph_of(&fixture)
    );
    let config = fixture.write_raw(codex(), &seed);
    set_settings(codex(), SERVER_NAME, &fixture.empty_env()).expect("the install");
    let expected = format!("Keep tests fast.\n\n{}", paragraph_of(&fixture));
    assert_eq!(
        doc_of(&config)["developer_instructions"].as_str(),
        Some(expected.as_str())
    );
}

#[test]
fn invalid_toml_is_refused_and_nothing_is_written() {
    let fixture = Fixture::new("codex-invalid");
    let seed = "[mcp_servers.clio\ncommand = \"/opt/clio/bin/clio\"\n";
    let config = fixture.write_raw(codex(), seed);
    let env = fixture.empty_env();
    assert!(refusal(check(codex(), SERVER_NAME, &env)).contains("is not valid TOML"));
    assert!(refusal(set_settings(codex(), SERVER_NAME, &env)).contains("is not valid TOML"));
    assert!(refusal(uninstall_settings(codex(), &env)).contains("is not valid TOML"));
    assert_eq!(read(&config), seed);
}

#[test]
fn a_key_of_the_wrong_type_is_refused_before_any_write() {
    for seed in [
        "developer_instructions = 5\n",
        "features = \"on\"\n",
        "mcp_servers = \"none\"\n",
    ] {
        let fixture = Fixture::new("codex-shape");
        let config = fixture.write_raw(codex(), seed);
        let detail = refusal(check(codex(), SERVER_NAME, &fixture.empty_env()));
        assert!(detail.contains("is not a"), "{seed}: {detail}");
        assert_eq!(read(&config), seed);
    }
}

#[test]
fn uninstall_removes_the_paragraph_and_the_flag_once_no_server_is_left() {
    let fixture = Fixture::new("codex-uninstall");
    let seed = format!(
        "developer_instructions = \"{}\"\n\n[features]\nmcp_2026_07_28 = true\n",
        paragraph_of(&fixture)
    );
    let config = fixture.write_raw(codex(), &seed);
    uninstall_settings(codex(), &fixture.empty_env()).expect("the uninstall");
    let doc = doc_of(&config);
    assert!(doc.get("developer_instructions").is_none(), "{doc}");
    assert!(doc.get("features").is_none(), "{doc}");
}

#[test]
fn uninstall_keeps_the_flag_while_another_server_remains() {
    let fixture = Fixture::new("codex-other-server");
    let seed = format!(
        "developer_instructions = \"Be brief.\\n\\n{}\"\n\n[features]\nmcp_2026_07_28 = true\nother_flag = true\n\n[mcp_servers.other]\n# keep this note\ncommand = \"/usr/bin/other\"\n",
        paragraph_of(&fixture)
    );
    let config = fixture.write_raw(codex(), &seed);
    uninstall_settings(codex(), &fixture.empty_env()).expect("the uninstall");
    let text = read(&config);
    assert!(text.contains("# keep this note"), "{text}");
    let doc = doc_of(&config);
    assert_eq!(doc["developer_instructions"].as_str(), Some("Be brief."));
    assert_eq!(doc["features"]["mcp_2026_07_28"].as_bool(), Some(true));
    assert_eq!(doc["features"]["other_flag"].as_bool(), Some(true));
}

#[test]
fn uninstall_leaves_a_config_without_clios_settings_byte_identical() {
    let fixture = Fixture::new("codex-clean");
    let config = fixture.write_raw(
        codex(),
        "model = \"gpt\"\n\n[mcp_servers.other]\ncommand = \"/usr/bin/other\"\n",
    );
    let before = read(&config);
    uninstall_settings(codex(), &fixture.empty_env()).expect("the uninstall");
    assert_eq!(read(&config), before);
}

#[test]
fn the_codex_home_directory_is_the_config_that_is_edited() {
    let fixture = Fixture::new("codex-home");
    let custom = fixture.root.join("custom-codex");
    fs::create_dir_all(&custom).expect("the directory can be created");
    fs::write(custom.join("config.toml"), CLIO_ENTRY).expect("the config can be written");
    let env = DelegateEnv {
        lookup: Box::new(|_: &str| Vec::new()),
        home: fixture.root.join("home"),
        codex_home: custom.clone(),
        clio_config_dir: fixture.root.join("clio-config"),
    };
    assert_eq!(env.config_path(codex()), custom.join("config.toml"));
    set_settings(codex(), SERVER_NAME, &env).expect("the install edits the Codex home");
    assert!(read(&custom.join("config.toml")).contains("mcp_2026_07_28"));
    assert!(
        !fixture.config_path(codex()).exists(),
        "the default location is untouched"
    );
}

#[test]
fn a_relative_home_is_refused_before_any_write() {
    let env = DelegateEnv {
        lookup: Box::new(|_: &str| Vec::new()),
        home: PathBuf::new(),
        codex_home: PathBuf::from(".codex"),
        clio_config_dir: PathBuf::new(),
    };
    assert!(refusal(check(codex(), SERVER_NAME, &env)).contains("absolute path"));
}

#[test]
fn a_missing_config_is_checked_but_never_created() {
    let fixture = Fixture::new("codex-missing");
    let env = fixture.empty_env();
    check(codex(), SERVER_NAME, &env).expect("a missing config passes the check");
    uninstall_settings(codex(), &env).expect("nothing to remove");
    assert!(refusal(set_settings(codex(), SERVER_NAME, &env)).contains("does not exist"));
    assert!(!fixture.config_path(codex()).exists());
}

#[test]
fn other_harnesses_have_no_settings_to_check_or_write() {
    let fixture = Fixture::new("codex-other");
    let env = fixture.empty_env();
    let opencode = record_named("opencode");
    check(opencode, SERVER_NAME, &env).expect("the check passes");
    set_settings(opencode, SERVER_NAME, &env).expect("nothing is written");
    uninstall_settings(opencode, &env).expect("nothing is removed");
    assert!(!fixture.root.join("home").exists());
}

#[test]
fn remove_paragraph_takes_its_separator_with_it() {
    assert_eq!(
        remove_paragraph("A\n\nP\n\nB", "P"),
        Some("A\n\nB".to_owned())
    );
    assert_eq!(remove_paragraph("P\n\nB", "P"), Some("B".to_owned()));
    assert_eq!(remove_paragraph("A\n\nP", "P"), Some("A".to_owned()));
    assert_eq!(remove_paragraph("P", "P"), Some(String::new()));
    assert_eq!(
        remove_paragraph("hello\n\n\nP", "P"),
        Some("hello\n".to_owned())
    );
    assert_eq!(remove_paragraph("A", "P"), None);
}
