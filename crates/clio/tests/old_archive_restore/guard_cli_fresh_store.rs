// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the fresh-store backup round trip through
//! real `clio` commands: a deployment with no erasure journal yet creates a
//! backup, and that backup restores (issue #1097).
//!
//! ## Owns
//! - The fresh-store create-then-restore scenario and its evidence line
//!
//! ## Does not own
//! - The refusals for an archive that records no authority (see `guard_cli`)
//! - The real `clio` driver and shared fixtures (see `guard_fixtures`)
//!
//! ## Boundary
//!
//! Changes to what a create records on a fresh deployment should normally
//! require changes here. Changes to the restore guard should not.
//!
//! Keep this module focused on the fresh-store round trip.

use crate::guard_fixtures::{backup_dir, journal_file, run_cli, run_restore};
use crate::support::{BANK, Scratch};
use clio_compliance::{JournalState, load_journal};
use serde_json::Value;

/// A backup made before any erasure starts the deployment's journal, records
/// that authority, and restores; the guard itself is unchanged, so an archive
/// that records no authority still refuses (see `guard_cli`).
#[test]
fn sqlite_fresh_store_backup_restores() {
    let scratch = Scratch::new("guard-cli-fresh-store");
    let backups = backup_dir(&scratch);
    let journal = journal_file(&scratch, "journal/erasure-journal.json");
    let kms = scratch.join("store/clio.kms.json");
    let db = scratch.join("store/clio.db");
    let db = db.to_str().expect("the store path is UTF-8");
    assert_eq!(
        load_journal(&journal),
        JournalState::Missing,
        "a fresh deployment"
    );

    let remembered = run_cli(
        &journal,
        &kms,
        &backups,
        &[
            "--db",
            db,
            "remember",
            "fresh note",
            "--category",
            "schema",
            "--actor",
            "agent",
            "--bank",
            BANK,
            "--output",
            "json",
        ],
    );
    assert_eq!(remembered.code, Some(0), "remember: {}", remembered.stderr);

    let created = run_cli(
        &journal,
        &kms,
        &backups,
        &["--db", db, "backup", "create", "--output", "json"],
    );
    assert_eq!(created.code, Some(0), "create: {}", created.stderr);
    let report: Value = serde_json::from_str(created.stdout.trim()).expect("the create report");
    assert!(
        report["authority_warning"].is_null(),
        "a fresh-store create records an authority: {report}"
    );
    let JournalState::Current(started) = load_journal(&journal) else {
        panic!("the create starts the deployment journal");
    };
    assert_eq!(started.generation, 0, "a new journal holds no denial");
    let snapshot = report["snapshot_id"].as_str().expect("the snapshot id");

    let restored = run_restore(&journal, &kms, &backups, db, &[snapshot]);
    assert_eq!(
        restored.code,
        Some(0),
        "the restore must pass: {}",
        restored.stderr
    );
    println!("RESTORED sqlite fresh-store archive={snapshot}");
}
