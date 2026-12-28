// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which of the two GitHub Copilot config files a real
//! `clio install` and `clio uninstall` run edits, over a home directory of the
//! test's own.
//!
//! ## Owns
//! - Install and uninstall runs with no VS Code user folder, with a folder that
//!   holds only what Clio wrote, and with a folder VS Code uses
//!
//! ## Does not own
//! - The resolution under test (`agent_harness_targets`)
//! - The command surface under test (`install_cli`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::install_cli::run_with_skills;
use crate::install_cli_decide::Verb;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// One test's own home directory, removed when the guard drops.
struct Home {
    root: PathBuf,
}

impl Home {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "clio-copilot-home-{}-{}",
            std::process::id(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the home can be created");
        Self { root }
    }

    fn vs_code_user(&self) -> PathBuf {
        self.root.join("Library/Application Support/Code/User")
    }

    fn vs_code_file(&self) -> PathBuf {
        self.vs_code_user().join("mcp.json")
    }

    fn copilot_file(&self) -> PathBuf {
        self.root.join(".copilot/mcp-config.json")
    }

    fn run(&self, verb: Verb) {
        let code = run_with_skills(
            verb,
            &["--harness".to_owned(), "github copilot".to_owned()],
            &|| Ok(PathBuf::from("/opt/clio/bin/clio")),
            &|| DirectWriteEnv::with(OsLayout::Mac, self.root.clone(), None, None, None),
            &|_, _| panic!("copilot is a direct-write harness"),
            &|_| panic!("copilot is a direct-write harness"),
            &|_, _, _, _| Ok(()),
        );
        assert_eq!(code, ExitCode::SUCCESS);
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn seed(path: &PathBuf, text: &str) {
    fs::create_dir_all(path.parent().expect("the file has a parent"))
        .expect("the parent can be created");
    fs::write(path, text).expect("the file can be written");
}

fn json(path: &PathBuf) -> serde_json::Value {
    let text = fs::read_to_string(path).expect("the config can be read");
    serde_json::from_str(&text).expect("the config is valid JSON")
}

const EARLIER_ENTRY: &str = r#"{"servers": {"clio": {"type": "stdio", "command": "clio"}}}"#;

#[test]
fn without_a_vs_code_folder_the_copilot_home_file_is_written_and_cleared() {
    let home = Home::new();

    home.run(Verb::Install);
    assert_eq!(
        json(&home.copilot_file())["mcpServers"]["clio"]["type"],
        "local"
    );
    assert!(
        !home.vs_code_user().exists(),
        "no VS Code folder is created"
    );

    home.run(Verb::Uninstall);
    assert!(
        json(&home.copilot_file())["mcpServers"]
            .get("clio")
            .is_none()
    );
    assert!(!home.vs_code_user().exists(), "uninstall creates nothing");
}

#[test]
fn a_folder_holding_only_what_clio_wrote_is_not_vs_code() {
    let home = Home::new();
    seed(&home.vs_code_file(), EARLIER_ENTRY);
    seed(&home.vs_code_user().join("mcp.json.clio-backup-1"), "{}");

    home.run(Verb::Install);
    assert_eq!(
        json(&home.copilot_file())["mcpServers"]["clio"]["type"],
        "local"
    );
    assert_eq!(
        fs::read_to_string(home.vs_code_file()).expect("the old file can be read"),
        EARLIER_ENTRY,
        "install writes one file"
    );

    home.run(Verb::Uninstall);
    assert!(
        json(&home.copilot_file())["mcpServers"]
            .get("clio")
            .is_none()
    );
    assert!(json(&home.vs_code_file())["servers"].get("clio").is_none());
}

#[test]
fn a_vs_code_folder_gets_the_entry_in_its_profile_file_only() {
    let home = Home::new();
    seed(&home.vs_code_user().join("settings.json"), "{}");

    home.run(Verb::Install);
    assert_eq!(
        json(&home.vs_code_file())["servers"]["clio"]["type"],
        "stdio"
    );
    assert!(!home.copilot_file().exists());

    home.run(Verb::Uninstall);
    assert!(json(&home.vs_code_file())["servers"].get("clio").is_none());
    assert!(!home.copilot_file().exists(), "uninstall creates nothing");
}

#[test]
fn uninstall_finds_the_copilot_home_entry_after_vs_code_arrives() {
    let home = Home::new();
    home.run(Verb::Install);
    seed(&home.vs_code_user().join("settings.json"), "{}");

    home.run(Verb::Uninstall);
    assert!(
        json(&home.copilot_file())["mcpServers"]
            .get("clio")
            .is_none()
    );
    assert!(!home.vs_code_file().exists(), "uninstall creates nothing");
}
