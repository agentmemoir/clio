// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module drives the real `clio` binary through a SQLite backup and a
//! restore dry run, each in its own process.
//!
//! ## Owns
//! - Proof that a restore reads a real store's archive in a process that has
//!   not opened a store first
//!
//! ## Does not own
//! - What the classifier reports (`restore_authority_sqlite_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn clio(dir: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_clio"))
        .args(args)
        .env_clear()
        .env("HOME", dir)
        .env("CLIO_DATA_DIR", dir)
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .current_dir(dir)
        .output()
        .expect("run clio");
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

/// A real store carries a vector virtual table. A restore classifies the
/// archive before it opens any store, so it must load that table's module
/// itself.
#[test]
fn a_restore_dry_run_reads_a_real_store_archive() {
    let dir = std::env::temp_dir().join(format!("am-restore-fresh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch");
    let db = dir.join("store.db").display().to_string();
    let run = |args: &[&str]| {
        let (ok, text) = clio(&dir, args);
        assert!(ok, "{args:?}: {text}");
        text
    };
    // A fact remembered with no named subject is its own subject.
    let remembered = run(&[
        "remember",
        "a fact",
        "--category",
        "tool_config",
        "--db",
        &db,
    ]);
    let subject = remembered
        .split("\"id\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("an item id")
        .to_owned();
    // A restore needs an erasure journal, which the first erasure opens.
    run(&[
        "erase",
        "--subject",
        &subject,
        "--basis",
        "GDPR_ART_17",
        "--request",
        "r1",
        "--confirm",
        "--actor",
        "harness",
        "--db",
        &db,
    ]);
    run(&[
        "remember",
        "another fact",
        "--category",
        "tool_config",
        "--db",
        &db,
    ]);
    run(&["backup", "create", "--db", &db]);
    let list = run(&["backup", "list", "--output", "json"]);
    let list: Value = serde_json::from_str(list.trim()).expect("list JSON");
    let id = list["snapshots"][0]["id"]
        .as_str()
        .expect("an id")
        .to_owned();

    run(&["backup", "restore", &id, "--db", &db, "--dry-run"]);
    std::fs::remove_dir_all(&dir).expect("clean up");
}
