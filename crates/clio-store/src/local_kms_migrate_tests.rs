// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for unit-testing store installation: temp-file
//! naming, parent-directory creation, and the atomic empty-store install.
//!
//! ## Owns
//! - The installation behavior assertions
//!
//! ## Does not own
//! - The key-store rows and format gate (see `local_kms_db_tests`)
//!
//! ## Boundary
//!
//! Changes to the installation behavior assertions should normally require
//! changes here.
//! Changes to the key-store rows and format gate should not require changes
//! here.
//!
//! Keep this file focused on store installation behavior.

use super::*;
use crate::local_kms_db::{SQLITE_MAGIC, insert_slot_if_absent};
use rusqlite::Connection;
use std::fs;
use std::io::Read as _;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

/// Fresh temp directory for one test, cleaned up by the caller.
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clio-kms-install-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn temp_paths_are_unique_and_stay_beside_the_store() {
    let dir = temp_dir("temp-names");
    let path = dir.join("clio.kms.json");

    let first = temp_path(&path, "create");
    let second = temp_path(&path, "wrap");

    assert_ne!(
        first, second,
        "concurrent creators must never share a temp file"
    );
    assert_eq!(first.parent(), Some(dir.as_path()));
    assert!(first.to_string_lossy().contains(".create"));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn create_parent_dir_makes_missing_parents_and_is_idempotent() {
    let dir = temp_dir("parents");
    let path = dir.join("deep").join("keys").join("clio.kms.json");

    create_parent_dir(&path).unwrap();
    assert!(path.parent().unwrap().is_dir());
    create_parent_dir(&path).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn install_empty_store_installs_once_and_keeps_the_winner() {
    let dir = temp_dir("install");
    let path = dir.join("clio.kms.json");

    install_empty_store(&path).unwrap();
    let mut magic = [0u8; 16];
    fs::File::open(&path)
        .unwrap()
        .read_exact(&mut magic)
        .unwrap();
    assert_eq!(&magic, SQLITE_MAGIC);
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "an installed store is owner-only"
    );

    // A second creator keeps the store that is already in place.
    let conn = Connection::open(&path).unwrap();
    insert_slot_if_absent(&conn, "s", 1, "k").unwrap();
    drop(conn);
    install_empty_store(&path).unwrap();
    let conn = Connection::open(&path).unwrap();
    let slots: i64 = conn
        .query_row("SELECT COUNT(*) FROM slots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        slots, 1,
        "a second install must not replace the winner's store"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_filesystem_without_hard_links_keeps_the_store_already_in_place() {
    let dir = temp_dir("no-hard-links");
    let path = dir.join("clio.kms.json");
    let second = dir.join("second");
    install_empty_store(&second).expect("the second creator's store");
    install_empty_store(&path).expect("the first creator's store");
    let first = Connection::open(&path).expect("the first store opens");

    place_store(&second, &path, |_, _| {
        Err(std::io::ErrorKind::Unsupported.into())
    })
    .expect("the second creator uses the store in place");

    // The first creator's open store is still the file at the path.
    insert_slot_if_absent(&first, "s", 1, "k").expect("the first creator writes");
    drop(first);
    let conn = Connection::open(&path).expect("the store opens");
    let slots: i64 = conn
        .query_row("SELECT COUNT(*) FROM slots", [], |row| row.get(0))
        .expect("the slots are counted");
    assert_eq!(slots, 1, "the store at the path holds the first slot");
    fs::remove_dir_all(&dir).expect("the directory is removed");
}

#[test]
fn a_filesystem_without_hard_links_gets_a_new_store() {
    let dir = temp_dir("no-hard-links-new");
    let path = dir.join("clio.kms.json");
    let built = dir.join("built");
    install_empty_store(&built).expect("the built store");

    place_store(&built, &path, |_, _| {
        Err(std::io::ErrorKind::Unsupported.into())
    })
    .expect("the store takes its name");

    let bytes = fs::read(&path).expect("the store");
    assert!(bytes.starts_with(SQLITE_MAGIC), "a whole store is in place");
    fs::remove_dir_all(&dir).expect("the directory is removed");
}

#[test]
fn install_empty_store_leaves_an_entry_it_did_not_create() {
    let dir = temp_dir("temp-name-taken");
    let path = dir.join("clio.kms.json");
    // The sequence is process-wide, so the next names are all taken here.
    let taken = temp_path(&path, "create");
    let name = taken.to_string_lossy().into_owned();
    let prefix = name.trim_end_matches(".create");
    let (stem, first) = prefix.rsplit_once('.').expect("a sequence number");
    let first: u64 = first.parse().expect("a sequence number");
    let decoys: Vec<PathBuf> = (first + 1..first + 65)
        .map(|seq| PathBuf::from(format!("{stem}.{seq}.create")))
        .collect();
    for decoy in &decoys {
        fs::write(decoy, b"not ours").expect("the decoy can be written");
    }

    install_empty_store(&path).expect("a taken temp name is skipped");

    for decoy in &decoys {
        let text = fs::read(decoy).expect("the decoy is still there");
        assert_eq!(text, b"not ours", "{}", decoy.display());
    }
    fs::remove_dir_all(&dir).unwrap();
}
