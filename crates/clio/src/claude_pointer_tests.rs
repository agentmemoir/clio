// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests for the Claude pointer. They cover one merged `SessionStart` entry, the keys and hooks Clio leaves alone, an uninstall that removes only Clio's entry, a refusal of a settings file that cannot be merged, and a hook command that prints the paragraph.

use super::{check, install, paragraph, uninstall};
use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::skill_uninstall_test_support::Scratch;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn env(home: &Path) -> DirectWriteEnv {
    DirectWriteEnv::with(OsLayout::Linux, home.to_path_buf(), None, None, None)
}

fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude/settings.json")
}

fn pointer_path(home: &Path) -> PathBuf {
    home.join(".claude/skills/clio-session-start.txt")
}

fn settings(home: &Path) -> Value {
    let text = std::fs::read_to_string(settings_path(home)).expect("settings file");
    serde_json::from_str(&text).expect("settings are JSON")
}

#[test]
fn install_writes_one_session_start_entry_and_the_pointer_file() {
    let home = Scratch::new("claude-pointer");
    install(&env(home.root.as_path())).expect("install into a fresh home");
    let groups = settings(home.root.as_path())["hooks"]["SessionStart"].clone();
    let groups = groups.as_array().expect("SessionStart is an array");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["hooks"][0]["type"], "command");
    assert_eq!(
        groups[0]["hooks"][0]["command"].as_str(),
        Some(format!("cat '{}'", pointer_path(home.root.as_path()).display()).as_str())
    );
    let text = std::fs::read_to_string(pointer_path(home.root.as_path())).expect("pointer file");
    assert!(text.starts_with("Clio is the memory provider."), "{text}");
}

#[test]
fn install_twice_keeps_one_entry_and_leaves_the_settings_bytes_alone() {
    let home = Scratch::new("claude-pointer");
    install(&env(home.root.as_path())).expect("first install");
    let first =
        std::fs::read(settings_path(home.root.as_path())).expect("settings after one install");
    install(&env(home.root.as_path())).expect("second install");
    let second =
        std::fs::read(settings_path(home.root.as_path())).expect("settings after two installs");
    assert_eq!(first, second);
    assert_eq!(
        settings(home.root.as_path())["hooks"]["SessionStart"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[test]
fn install_and_uninstall_keep_every_other_key_and_hook() {
    let home = Scratch::new("claude-pointer");
    std::fs::create_dir_all(home.root.as_path().join(".claude")).expect("claude dir");
    let user_group = json!({"hooks": [{"type": "command", "command": "echo user"}]});
    let before = json!({
        "theme": "dark",
        "hooks": {
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo pre"}]}],
            "SessionStart": [user_group]
        }
    });
    std::fs::write(settings_path(home.root.as_path()), before.to_string()).expect("seed settings");

    install(&env(home.root.as_path())).expect("install beside a user hook");
    let installed = settings(home.root.as_path());
    assert_eq!(installed["theme"], "dark");
    assert_eq!(
        installed["hooks"]["PreToolUse"],
        before["hooks"]["PreToolUse"]
    );
    let groups = installed["hooks"]["SessionStart"]
        .as_array()
        .expect("SessionStart is an array");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0], user_group);

    uninstall(&env(home.root.as_path())).expect("uninstall");
    assert_eq!(settings(home.root.as_path()), before);
}

#[test]
fn uninstall_removes_the_containers_that_only_clio_filled() {
    let home = Scratch::new("claude-pointer");
    install(&env(home.root.as_path())).expect("install into a fresh home");
    uninstall(&env(home.root.as_path())).expect("uninstall");
    assert_eq!(settings(home.root.as_path()), json!({}));
    assert!(
        !pointer_path(home.root.as_path()).exists(),
        "the pointer file is removed"
    );
}

#[test]
fn uninstall_without_a_clio_entry_leaves_the_settings_bytes_alone() {
    let home = Scratch::new("claude-pointer");
    std::fs::create_dir_all(home.root.as_path().join(".claude")).expect("claude dir");
    let seeded = r#"{"hooks":{"SessionStart":[]}}"#;
    std::fs::write(settings_path(home.root.as_path()), seeded).expect("seed settings");
    uninstall(&env(home.root.as_path())).expect("uninstall with no Clio entry");
    let after = std::fs::read_to_string(settings_path(home.root.as_path())).expect("settings");
    assert_eq!(after, seeded);
}

#[test]
fn install_refreshes_an_older_clio_command_without_a_second_entry() {
    let home = Scratch::new("claude-pointer");
    std::fs::create_dir_all(home.root.as_path().join(".claude")).expect("claude dir");
    let older = json!({"hooks": {"SessionStart": [{"hooks": [
        {"type": "command", "command": "cat '/old/place/clio-session-start.txt'"}
    ]}]}});
    std::fs::write(settings_path(home.root.as_path()), older.to_string()).expect("seed settings");
    install(&env(home.root.as_path())).expect("install over an older entry");
    let groups = settings(home.root.as_path())["hooks"]["SessionStart"].clone();
    assert_eq!(groups.as_array().map(Vec::len), Some(1));
    assert_eq!(
        groups[0]["hooks"][0]["command"].as_str(),
        Some(format!("cat '{}'", pointer_path(home.root.as_path()).display()).as_str())
    );
}

#[test]
fn invalid_settings_are_refused_before_anything_is_written() {
    let home = Scratch::new("claude-pointer");
    std::fs::create_dir_all(home.root.as_path().join(".claude")).expect("claude dir");
    let seeded = r#"{"theme": "#;
    std::fs::write(settings_path(home.root.as_path()), seeded).expect("seed settings");
    let error = install(&env(home.root.as_path())).expect_err("invalid JSON is refused");
    assert!(
        error.contains("is not valid JSON, so it was not changed"),
        "{error}"
    );
    assert!(check(&env(home.root.as_path())).is_err());
    assert!(uninstall(&env(home.root.as_path())).is_err());
    assert!(
        !home.root.as_path().join(".claude/skills").exists(),
        "no skill folder is created"
    );
    let after = std::fs::read_to_string(settings_path(home.root.as_path())).expect("settings");
    assert_eq!(after, seeded);
}

#[test]
fn a_settings_file_that_is_not_an_object_is_refused() {
    let home = Scratch::new("claude-pointer");
    std::fs::create_dir_all(home.root.as_path().join(".claude")).expect("claude dir");
    std::fs::write(settings_path(home.root.as_path()), "[]").expect("seed settings");
    let error = install(&env(home.root.as_path())).expect_err("a JSON array is refused");
    assert!(error.contains("does not hold a JSON object"), "{error}");
}

#[test]
fn paragraph_names_the_three_skills_by_absolute_path_within_600_characters() {
    let text = paragraph(Path::new("/Users/example/.claude/skills"));
    assert!(text.len() <= 600, "{} characters", text.len());
    for skill in ["clio-recall", "clio-remember", "clio-mcp"] {
        assert!(
            text.contains(&format!("/Users/example/.claude/skills/{skill}/SKILL.md")),
            "{skill} is named by its absolute path"
        );
    }
}

#[test]
fn the_hook_command_prints_the_paragraph_even_when_the_home_has_a_quote() {
    let home = Scratch::new("claude-pointer");
    let quoted_home = home.root.as_path().join("it's home");
    std::fs::create_dir_all(&quoted_home).expect("home with a quote");
    install(&env(&quoted_home)).expect("install");
    let command = settings(&quoted_home)["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .expect("hook command")
        .to_owned();
    let output = Command::new("sh")
        .arg("-c")
        .arg(&command)
        .output()
        .expect("run the hook command");
    assert!(output.status.success(), "the hook command exits 0");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        paragraph(&quoted_home.join(".claude/skills"))
    );
}

#[test]
fn install_and_uninstall_use_the_claude_config_dir_and_leave_the_home_alone() {
    let home = Scratch::new("claude-pointer");
    let config = home.root.as_path().join("cfg");
    let env = env(home.root.as_path()).with_claude_config_dir(config.clone());
    install(&env).expect("install into the Claude config dir");
    let pointer = config.join("skills/clio-session-start.txt");
    let text =
        std::fs::read_to_string(config.join("settings.json")).expect("settings in the config dir");
    assert!(
        text.contains(&pointer.display().to_string()),
        "the hook names the pointer in the config dir: {text}"
    );
    assert!(pointer.is_file(), "the pointer file is in the config dir");
    assert!(
        !settings_path(home.root.as_path()).exists(),
        "no home settings file is created"
    );
    assert!(
        !pointer_path(home.root.as_path()).exists(),
        "no home pointer file is created"
    );
    uninstall(&env).expect("uninstall from the Claude config dir");
    assert!(!pointer.exists(), "the pointer file is removed");
}

/// #1028: a link at the skills directory is refused before the settings are
/// changed, and no pointer is written through it.
#[cfg(unix)]
#[test]
fn a_linked_skills_directory_is_refused_and_its_target_stays_empty() {
    let home = Scratch::new("claude-pointer");
    let victim = home.root.join("victim");
    std::fs::create_dir(&victim).expect("create the victim");
    std::fs::create_dir(home.root.join(".claude")).expect("create the claude directory");
    std::os::unix::fs::symlink(&victim, home.root.join(".claude/skills")).expect("plant the link");

    assert!(install(&env(home.root.as_path())).is_err());

    assert_eq!(
        std::fs::read_dir(&victim).expect("read the victim").count(),
        0
    );
    assert!(
        !settings_path(home.root.as_path()).exists(),
        "the settings are not written"
    );
}

/// #1028: uninstall removes the pointer through the held skills directory, so
/// a link there removes nothing in its target.
#[test]
fn uninstall_through_a_linked_skills_directory_removes_nothing() {
    let home = Scratch::new("claude-pointer-uninstall");
    let victim = home.root.join("victim");
    std::fs::create_dir(&victim).expect("create the victim");
    let planted = victim.join("clio-session-start.txt");
    std::fs::write(&planted, b"keep").expect("write the victim file");
    std::fs::create_dir(home.root.join(".claude")).expect("create the claude directory");
    std::os::unix::fs::symlink(&victim, home.root.join(".claude/skills")).expect("plant the link");

    assert!(uninstall(&env(home.root.as_path())).is_err());

    assert_eq!(
        std::fs::read(&planted).expect("the victim file stays"),
        b"keep"
    );
}
