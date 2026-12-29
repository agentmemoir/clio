// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running a delegate harness install through the real binary on a machine that names its home directory only in `USERPROFILE`, as a default Windows session does.
//!
//! ## Owns
//! - A scratch home, a stub vendor command on `PATH`, and an empty working directory
//! - The install outcome and where its files land, for Codex and `OpenCode`
//! - A Hermes install that a relative root refuses, which must write nothing
//!
//! ## Does not own
//! - The delegate flow itself, which its own tests cover with an injected environment
//!
//! ## Boundary
//!
//! Changes to how the binary finds the home directory should normally require changes here. Changes to a vendor's config shape should require changes here only when its stub writes that shape.
//!
//! Keep this module focused on the home directory of a delegate install.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A directory this test owns under the target directory, where a stub can run. Removed on drop.
struct Scratch {
    root: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Run `clio install --harness <harness>` with `USERPROFILE` set, `HOME` unset, and `vars` added, where `stub` is the body of the vendor command.
fn install_without_home(harness: &str, stub: &str, vars: &[(&str, &str)]) -> (Scratch, Output) {
    let scratch = Scratch {
        root: Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("delegate-home-{harness}-{}", std::process::id())),
    };
    let [home, bin, cwd] = ["home", "bin", "cwd"].map(|name| scratch.root.join(name));
    for dir in [&home, &bin, &cwd] {
        std::fs::create_dir_all(dir).expect("a scratch directory");
    }
    let vendor = bin.join(harness);
    std::fs::write(&vendor, format!("#!/bin/sh\n{stub}\n")).expect("the stub");
    std::fs::set_permissions(&vendor, std::fs::Permissions::from_mode(0o755))
        .expect("an executable stub");
    let output = Command::new(env!("CARGO_BIN_EXE_clio"))
        .args(["install", "--harness", harness])
        .current_dir(&cwd)
        .env_clear()
        .env("PATH", &bin)
        .env("USERPROFILE", &home)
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
        "the install wrote under the working directory"
    );
    (scratch, output)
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
    let (scratch, output) = install_without_home(
        "codex",
        r#"command -p mkdir -p "$USERPROFILE/.codex"
printf '[mcp_servers.clio]\ncommand = "%s"\nargs = ["mcp", "stdio"]\n' "$5" > "$USERPROFILE/.codex/config.toml""#,
        &[],
    );
    assert_installed(&output);
    assert!(scratch.root.join("home/.codex/AGENTS.md").is_file());
}

#[test]
fn opencode_install_takes_the_home_from_userprofile_when_home_is_unset() {
    // The add argv is `mcp add --global clio -- <exe> mcp stdio`.
    let (scratch, output) = install_without_home(
        "opencode",
        r#"command -p mkdir -p "$USERPROFILE/.config/opencode"
printf '{"mcp":{"clio":{"command":"%s","args":["mcp","stdio"]}}}' "$6" > "$USERPROFILE/.config/opencode/opencode.json""#,
        &[],
    );
    assert_installed(&output);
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
fn hermes_install_refuses_a_relative_hermes_home_before_it_writes() {
    let (scratch, output) =
        install_without_home("hermes", "exit 1", &[("HERMES_HOME", "relative")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("HERMES_HOME"), "{stderr}");
    assert_eq!(
        std::fs::read_dir(scratch.root.join("home"))
            .expect("the home directory")
            .count(),
        0,
        "the refused install wrote under the home directory"
    );
}
