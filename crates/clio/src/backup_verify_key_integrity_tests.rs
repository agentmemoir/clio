// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that `clio backup verify` runs the key store's own check
//! on the key member: a key store with the SQLite head and the recorded size
//! but damaged pages fails the pass, as a restore refuses it.
//!
//! ## Owns
//! - The damaged-key-store verify assertion over a real snapshot
//!
//! ## Does not own
//! - The command implementation (`backup_verify_cli`)
//! - The other verify cases (see `backup_verify_cli_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::backup_cli_fixtures::{Scratch, populated_store, run_json_in};
use serde_json::json;

/// The bytes of the key store's second page, which the damage overwrites.
const SECOND_PAGE: std::ops::Range<usize> = 4096..8192;

/// Read every member of the archive at `path`, in archive order.
fn members(path: &Path) -> Vec<(String, Vec<u8>)> {
    let file = std::fs::File::open(path).expect("open the archive");
    let mut reader = clio_backup::ArchiveReader::new(file).expect("read the archive");
    let mut out = Vec::new();
    while let Some(header) = reader.next_member().expect("the next member") {
        let mut bytes = Vec::new();
        reader.read_current(&mut bytes).expect("read the member");
        out.push((header.name, bytes));
    }
    out
}

/// A key store whose second page is overwritten keeps its head and its size,
/// so the manifest's record still matches it; only SQLite's own integrity check
/// can see the damage, and a restore runs that check before it replaces
/// anything. Verify must not pass what restore refuses.
#[test]
fn a_key_store_with_damaged_pages_fails_verify() {
    let scratch = Scratch::new("verify-key-pages");
    populated_store(&scratch.join("clio.db"), 4, 8);
    let (code, created, err) = run_json_in(&scratch, &["create"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    let id = created["snapshot_id"].as_str().expect("an id").to_owned();
    let path = PathBuf::from(created["path"].as_str().expect("a path"));

    let mut members = members(&path);
    let (_, keys) = members
        .iter_mut()
        .find(|(name, _)| name == clio_backup::KEY_MEMBER)
        .expect("the snapshot carries a key member");
    assert!(keys.len() >= SECOND_PAGE.end, "{} bytes", keys.len());
    for (index, byte) in keys[SECOND_PAGE].iter_mut().enumerate() {
        *byte = u8::try_from(index % 251).expect("below 256") ^ 0xA5;
    }
    let raw: Vec<(&str, &[u8])> = members
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    std::fs::write(
        &path,
        clio_backup::container::archive_from_raw_members_for_tests(&raw),
    )
    .expect("write the damaged archive");

    let (code, payload, err) = run_json_in(&scratch, &["verify", &id]);

    assert_ne!(code, ExitCode::SUCCESS, "{err} {payload}");
    assert_eq!(payload["ok"], json!(false), "{payload}");
    let integrity = format!("{} integrity", clio_backup::KEY_MEMBER);
    assert_eq!(payload["failed"], json!([integrity]), "{payload}");
}
