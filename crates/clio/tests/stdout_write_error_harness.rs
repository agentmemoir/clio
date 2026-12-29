// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the process reaction to a stdout that refuses a write: a
//! command whose output is lost must not exit 0.
//!
//! ## Owns
//! - The end-to-end assertion over the real binary, for each command surface
//!
//! ## Does not own
//! - A reader that goes away (`broken_pipe_harness`, `server_sigpipe_harness`)
//! - In-process output shaping (`cli_output`)
//!
//! ## Boundary
//!
//! Tests here break when the process-level output contract changes; they never
//! change it.
//!
//! The refusing stdout is a datagram socket with no peer, so this file is
//! Unix-only. A full filesystem or a quota refuses a write the same way.

#![cfg(unix)]

mod common;

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// One command for each surface that writes through the checked stdout.
const COMMANDS: &[&[&str]] = &[
    &["remember", "stdout harness fact", "--category", "persona"],
    &["recall", "harness"],
    &["compose-context", "harness", "--budget-tokens", "500"],
    &["stats"],
    &["get", "--help"],
    &["history", "--help"],
    &["consolidate", "--help"],
    &["auth", "--help"],
    &["auth", "token", "--help"],
    &["backup", "list"],
    &["backup", "--help"],
    &["compliance", "inventory"],
    &["config", "get"],
    &["ranking", "get"],
    &["sync", "status"],
    &["sync", "key", "status"],
    &["ops", "diagnose"],
    &["ops", "verify"],
    &["setup", "--help"],
    &["help", "--json"],
];

/// Run one command over a store under `home`, with the given stdout.
fn run(home: &Path, args: &[&str], stdout: Stdio) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clio"));
    cmd.env_clear().env("HOME", home);
    if let Some(pattern) = std::env::var_os("LLVM_PROFILE_FILE") {
        cmd.env("LLVM_PROFILE_FILE", pattern);
    }
    common::seed_key(&mut cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .output()
        .expect("spawn clio")
}

/// A stdout that refuses every write.
fn unwritable() -> Stdio {
    let socket = UnixDatagram::unbound().expect("datagram socket");
    Stdio::from(OwnedFd::from(socket))
}

#[test]
fn a_command_whose_output_cannot_be_written_fails_and_says_so() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("clio-stdout-write-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let home = common::Scratch::adopt(dir);

    let silent: Vec<String> = COMMANDS
        .iter()
        .filter_map(|args| {
            let output = run(&home, args, unwritable());
            let stderr = String::from_utf8_lossy(&output.stderr);
            let told = output.status.code() == Some(1) && stderr.contains("output_write_failed");
            (!told).then(|| format!("{args:?}: {} {stderr}", output.status))
        })
        .collect();

    assert!(silent.is_empty(), "{}", silent.join("\n"));
}

/// The check above means nothing if a command fails before it writes.
#[test]
fn the_same_commands_write_their_output_to_a_pipe() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("clio-stdout-pipe-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let home = common::Scratch::adopt(dir);

    for args in COMMANDS {
        let output = run(&home, args, Stdio::piped());
        assert!(!output.stdout.is_empty(), "{args:?} printed nothing");
    }
}
