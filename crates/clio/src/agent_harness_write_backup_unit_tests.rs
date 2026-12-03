// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the backup entry points on their failure edges: a source
//! that is not there, and a copy that cannot start. Each test checks that no
//! backup entry is left behind.
//!
//! ## Owns
//! - `backup_file_at` returning no backup for a missing source
//! - `write_backup` refusing a missing source and creating no target
//!
//! ## Does not own
//! - The exclusive-create and symlink refusals (see `agent_harness_write_backup_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use std::fs;
use std::path::PathBuf;

fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clio-backup-unit-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn backup_file_at_a_missing_source_returns_none_and_writes_nothing() {
    let dir = scratch("missing-source");
    let source = dir.join("config.json");

    let result = backup_file_at(&source, 7);
    let stamped = dir.join("config.json.clio-backup-7");
    let stamped_exists = stamped.exists();
    let _ = fs::remove_dir_all(&dir);

    assert!(
        matches!(result, Ok(None)),
        "a source with no file has nothing to back up"
    );
    assert!(
        !stamped_exists,
        "no backup entry is created for a missing source"
    );
}

#[test]
fn write_backup_of_a_missing_source_fails_and_creates_no_target() {
    let dir = scratch("write-missing-source");
    let source = dir.join("config.json");
    let target = dir.join("config.json.clio-backup-1");

    let result = write_backup(&source, &target);
    let target_exists = target.exists();
    let _ = fs::remove_dir_all(&dir);

    assert!(
        result.is_err(),
        "the source cannot be opened, so the copy is refused"
    );
    assert!(
        !target_exists,
        "a failed copy leaves no entry at the backup name"
    );
}
