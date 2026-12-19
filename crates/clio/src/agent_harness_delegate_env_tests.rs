// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests for the delegate environment. They cover the config file each delegate harness keeps, with its vendor variable set and unset, and the production read of the home directory.

use super::DelegateEnv;
use crate::agent_harness::resolve;
use std::path::PathBuf;

fn env(home: &str) -> DelegateEnv {
    DelegateEnv::with(|_| Vec::new(), PathBuf::from(home), PathBuf::from("/clio"))
}

fn config_of(name: &str, env: &DelegateEnv) -> PathBuf {
    env.config_path(resolve(name).expect("a supported harness"))
}

#[test]
fn claude_config_file_is_in_the_claude_config_dir_when_set() {
    let env = env("/home/u").with_claude_config_dir(PathBuf::from("/cfg/claude"));
    assert_eq!(
        config_of("claude", &env),
        PathBuf::from("/cfg/claude/.claude.json")
    );
}

#[test]
fn claude_config_file_is_the_home_file_when_the_config_dir_is_unset() {
    let env = env("/home/u");
    assert_eq!(
        config_of("claude", &env),
        PathBuf::from("/home/u/.claude.json")
    );
}

#[test]
fn opencode_config_file_is_under_xdg_config_home_when_set() {
    let env = env("/home/u").with_xdg_config_home(PathBuf::from("/xdg"));
    assert_eq!(
        config_of("opencode", &env),
        PathBuf::from("/xdg/opencode/opencode.json")
    );
}

#[test]
fn opencode_config_file_is_under_the_home_config_dir_when_unset() {
    let env = env("/home/u");
    assert_eq!(
        config_of("opencode", &env),
        PathBuf::from("/home/u/.config/opencode/opencode.json")
    );
}

#[test]
fn codex_config_file_is_in_codex_home() {
    let env = env("/home/u").with_codex_home(PathBuf::from("/codex"));
    assert_eq!(
        config_of("codex", &env),
        PathBuf::from("/codex/config.toml")
    );
}

#[test]
fn other_harnesses_keep_the_registry_file_under_the_home() {
    let env = env("/home/u")
        .with_claude_config_dir(PathBuf::from("/cfg/claude"))
        .with_xdg_config_home(PathBuf::from("/xdg"));
    assert_eq!(
        config_of("antigravity", &env),
        PathBuf::from("/home/u/.gemini/config/mcp_config.json")
    );
}

#[test]
fn production_reads_the_home_directory_from_the_environment() {
    let expected = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    assert_eq!(DelegateEnv::production().home, expected);
}

#[test]
fn a_relative_home_claude_dir_or_codex_home_is_refused_before_any_write() {
    let refusing = |env: DelegateEnv| env.relative_root();
    let absolute = || {
        DelegateEnv::with(
            |_| Vec::new(),
            PathBuf::from("/home/u"),
            PathBuf::from("/home/u/.config/clio"),
        )
    };
    assert_eq!(refusing(absolute()), None);
    assert_eq!(
        refusing(absolute().with_claude_config_dir(PathBuf::from("relative/cfg"))),
        Some("CLAUDE_CONFIG_DIR")
    );
    assert_eq!(
        refusing(DelegateEnv::with(
            |_| Vec::new(),
            PathBuf::from("home/u"),
            PathBuf::from("/x")
        )),
        Some("HOME")
    );
    assert_eq!(
        refusing(absolute().with_codex_home(PathBuf::from("relative/codex"))),
        Some("CODEX_HOME")
    );
}
