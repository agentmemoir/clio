// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running a harness command through the real binary in an environment that could stop it part way: a home directory named only in `USERPROFILE`, as on a default Windows session, or a harness root that is a relative path.
//!
//! ## Owns
//! - A scratch home, a stub vendor command on `PATH`, and an empty working directory
//! - The install outcome and where its files land, for Codex and `OpenCode`
//! - A refused command, which must change no file
//!
//! ## Does not own
//! - The registration flows themselves, which their own tests cover with an injected environment
//!
//! ## Boundary
//!
//! Changes to how the binary finds the home directory or a harness root should normally require changes here. Changes to a vendor's config shape should require changes here only when its stub writes that shape.
//!
//! Keep this module focused on what a harness command does to files under the environment it is given.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A directory this test owns under the target directory, where a stub can run. Removed on drop.
struct Scratch {
    root: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A scratch home, a vendor command on `PATH` whose body is `stub`, and an empty working directory.
fn scratch(harness: &str, stub: &str) -> Scratch {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let scratch = Scratch {
        root: Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("delegate-home-{}-{next}", std::process::id())),
    };
    let [home, bin, cwd] = ["home", "bin", "cwd"].map(|name| scratch.root.join(name));
    for dir in [&home, &bin, &cwd] {
        std::fs::create_dir_all(dir).expect("a scratch directory");
    }
    let vendor = bin.join(harness);
    std::fs::write(&vendor, format!("#!/bin/sh\n{stub}\n")).expect("the stub");
    std::fs::set_permissions(&vendor, std::fs::Permissions::from_mode(0o755))
        .expect("an executable stub");
    scratch
}

/// Run `clio <verb> --harness <harness>` with `USERPROFILE` set, `HOME` unset, and `vars` added.
fn clio(scratch: &Scratch, verb: &str, harness: &str, vars: &[(&str, &str)]) -> Output {
    let cwd = scratch.root.join("cwd");
    let output = Command::new(env!("CARGO_BIN_EXE_clio"))
        .args([verb, "--harness", harness])
        .current_dir(&cwd)
        .env_clear()
        .env("PATH", scratch.root.join("bin"))
        .env("USERPROFILE", scratch.root.join("home"))
        .env("CLIO_DATA_DIR", scratch.root.join("data"))
        .envs(vars.iter().copied())
        // A coverage build writes its profile into the working directory without this.
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|path| ("LLVM_PROFILE_FILE", path)))
        .stdin(Stdio::null())
        .output()
        .expect("spawn clio");
    assert_eq!(
        std::fs::read_dir(&cwd)
            .expect("the working directory")
            .count(),
        0,
        "clio wrote under the working directory"
    );
    output
}

fn assert_installed(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn codex_install_takes_the_home_from_userprofile_when_home_is_unset() {
    // The add argv is `mcp add clio -- <exe> mcp stdio`.
    let scratch = scratch(
        "codex",
        r#"command -p mkdir -p "$USERPROFILE/.codex"
printf '[mcp_servers.clio]\ncommand = "%s"\nargs = ["mcp", "stdio"]\n' "$5" > "$USERPROFILE/.codex/config.toml""#,
    );
    assert_installed(&clio(&scratch, "install", "codex", &[]));
    assert!(scratch.root.join("home/.codex/AGENTS.md").is_file());
}

#[test]
fn opencode_install_takes_the_home_from_userprofile_when_home_is_unset() {
    // The add argv is `mcp add --global clio -- <exe> mcp stdio`.
    let scratch = scratch(
        "opencode",
        r#"command -p mkdir -p "$USERPROFILE/.config/opencode"
printf '{"mcp":{"clio":{"command":"%s","args":["mcp","stdio"]}}}' "$6" > "$USERPROFILE/.config/opencode/opencode.json""#,
    );
    assert_installed(&clio(&scratch, "install", "opencode", &[]));
    let home = scratch.root.join("home");
    let config = std::fs::read_to_string(home.join(".config/opencode/opencode.json"))
        .expect("the OpenCode config");
    let clio_config = home.join(".config/clio");
    assert!(
        config.contains(clio_config.to_str().expect("a UTF-8 path")),
        "{config}"
    );
}

#[test]
fn install_refuses_a_relative_harness_root_before_it_writes() {
    for (harness, root, message) in [
        ("claude", "CLAUDE_CONFIG_DIR", "CLAUDE_CONFIG_DIR"),
        ("codex", "CODEX_HOME", "CODEX_HOME"),
        ("hermes", "HERMES_HOME", "HERMES_HOME"),
        (
            "github copilot",
            "COPILOT_HOME",
            "cannot resolve the config file",
        ),
    ] {
        let scratch = scratch(harness, "exit 1");
        let output = clio(&scratch, "install", harness, &[(root, "relative")]);
        assert!(!output.status.success(), "{harness}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{harness}: {stderr}");
        let written = std::fs::read_dir(scratch.root.join("home"))
            .expect("the home directory")
            .count();
        assert_eq!(written, 0, "{harness} wrote before it refused");
    }
}

#[test]
fn claude_uninstall_keeps_the_session_pointer_when_the_registration_would_be_refused() {
    let scratch = scratch("claude", "exit 1");
    // The vendor command fails, after the skills and the session-start pointer are written.
    clio(&scratch, "install", "claude", &[]);
    let settings = scratch.root.join("home/.claude/settings.json");
    let before = std::fs::read_to_string(&settings).expect("the pointer is written");
    let claude_dir = scratch.root.join("home/.claude");
    let claude_dir = claude_dir.to_str().expect("a UTF-8 path");
    let refused: [&[(&str, &str)]; 2] = [
        &[("CODEX_HOME", "relative")],
        // No home directory, with the Claude files still reachable.
        &[("USERPROFILE", ""), ("CLAUDE_CONFIG_DIR", claude_dir)],
    ];
    for vars in refused {
        let output = clio(&scratch, "uninstall", "claude", vars);
        assert!(!output.status.success(), "{vars:?}");
        let after = std::fs::read_to_string(&settings).expect("the settings file");
        assert_eq!(after, before, "{vars:?}");
    }
}
