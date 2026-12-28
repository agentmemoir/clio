// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what the destroyed keys of a key store
//! become when a restore replaces it.
//!
//! ## Owns
//! - The rule for each slot, also when the two key stores have different tags
//! - The key stores in place that are only replaced, and the ones that refuse
//! - The write lock on the key store in place
//!
//! ## Does not own
//! - The placement of a whole file (`restore_key_swap_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::dek::{DekProvider, LocalDevKms};
use crate::restore_key_swap::{KeyStoreHold, KeySwapReport};
use crate::restore_swap::KeyPlacement;
use crate::restore_swap::tests::{Scratch, damaged_key};
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A key store at `name` with a key for each of `names`.
fn key_store(scratch: &Scratch, name: &str, names: &[&str]) -> PathBuf {
    crate::kms_migrate::install_test_key();
    let path = scratch.join(name);
    let kms = LocalDevKms::open_persistent(&path).unwrap();
    for name in names {
        kms.ensure_dek(name).unwrap();
    }
    path
}

fn destroy(path: &Path, name: &str) {
    let kms = LocalDevKms::open_persistent(path).unwrap();
    kms.destroy_dek(name).unwrap();
}

fn run_sql(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn set_tag(path: &Path, tag: &str) {
    run_sql(
        path,
        &format!("INSERT INTO meta (key, value) VALUES ('bank_slot_tag', '{tag}')"),
    );
}

fn meta(path: &Path, key: &str) -> Option<String> {
    let sql = "SELECT value FROM meta WHERE key = ?1";
    let conn = Connection::open(path).unwrap();
    conn.query_row(sql, [key], |row| row.get(0))
        .optional()
        .unwrap()
}

/// The slots of a key store by name, each with its sealed key.
fn stored(path: &Path) -> BTreeMap<String, Option<String>> {
    let conn = Connection::open(path).unwrap();
    let mut all = conn
        .prepare("SELECT subject_id, key_b64 FROM slots")
        .unwrap();
    all.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn restore(staged: &Path, live: &Path) -> Result<KeySwapReport, AmError> {
    let key = KeyPlacement {
        staged: staged.to_path_buf(),
        destination: live.to_path_buf(),
    };
    KeyStoreHold::take(&key).map(|hold| hold.place())
}

#[test]
fn only_the_destroyed_slots_of_the_replaced_key_store_are_carried_over() {
    let scratch = Scratch::new("destroyed-rule");
    let in_archive = ["archive-only", "both", "destroyed-in-archive", "destroyed"];
    let staged = key_store(&scratch, "staged", &in_archive);
    destroy(&staged, "destroyed-in-archive");
    let in_place = ["live-only", "both", "destroyed-in-archive", "destroyed"];
    let live = key_store(&scratch, "live", &in_place);
    destroy(&live, "destroyed");
    destroy(&live, "destroyed-and-not-in-archive");
    let archive = stored(&staged);

    let report = restore(&staged, &live).unwrap();

    assert!(report.replaced && !report.is_partial(), "{report:?}");
    let after = stored(&live);
    assert_eq!(after["archive-only"], archive["archive-only"]);
    assert_eq!(after["both"], archive["both"]);
    for slot in [
        "destroyed-in-archive",
        "destroyed",
        "destroyed-and-not-in-archive",
    ] {
        assert_eq!(after[slot], None, "{slot}");
    }
    assert_eq!(after.len(), 5, "no other key of the replaced key store");
}

/// The restored database names its slots by the archive's tag, so an erasure
/// cannot reach a live key under another one.
#[test]
fn no_live_key_under_another_tag_stays_after_a_restore() {
    let scratch = Scratch::new("destroyed-tag");
    let staged = key_store(&scratch, "staged", &[]);
    let live = key_store(&scratch, "live", &[]);
    for (path, tag) in [(&staged, "a"), (&live, "b")] {
        LocalDevKms::open_persistent(path)
            .unwrap()
            .ensure_dek("shared")
            .unwrap();
        set_tag(path, tag);
        let kms = LocalDevKms::open_persistent(path).unwrap();
        for subject in ["kept", "erased"] {
            let slot = clio_types::subject_bank_key_slot(tag, "bank", subject);
            kms.ensure_dek(&slot).unwrap();
        }
    }
    let slot = |tag, subject| clio_types::subject_bank_key_slot(tag, "bank", subject);
    destroy(&live, &slot("b", "erased"));

    restore(&staged, &live).unwrap();

    assert_eq!(meta(&live, "bank_slot_tag").as_deref(), Some("a"));
    let after = stored(&live);
    assert_eq!(after[&slot("b", "erased")], None);
    assert!(!after.contains_key(&slot("b", "kept")));
    assert!(after[&slot("a", "kept")].is_some());
}

#[test]
fn an_archive_of_the_released_format_moves_to_the_current_one_when_a_slot_is_carried() {
    let scratch = Scratch::new("destroyed-format");
    for (destroyed, expected) in [(false, "2"), (true, "3")] {
        let staged = key_store(&scratch, "staged", &["archived"]);
        let live = key_store(&scratch, "live", &["live"]);
        run_sql(
            &staged,
            "UPDATE meta SET value = '2' WHERE key = 'format_version'",
        );
        if destroyed {
            destroy(&live, "live");
        }

        restore(&staged, &live).unwrap();

        assert_eq!(meta(&live, "format_version").as_deref(), Some(expected));
    }
}

#[test]
fn no_other_process_destroys_a_key_between_the_read_and_the_replacement() {
    let scratch = Scratch::new("destroyed-lock");
    let staged = key_store(&scratch, "staged", &["shared"]);
    let live = key_store(&scratch, "live", &["shared"]);
    let other = Connection::open(&live).unwrap();
    other
        .busy_timeout(std::time::Duration::from_millis(1))
        .unwrap();
    let key = KeyPlacement {
        staged,
        destination: live.clone(),
    };
    let erase = "UPDATE slots SET key_b64 = NULL WHERE subject_id = 'shared'";

    let hold = KeyStoreHold::take(&key).unwrap();
    assert!(other.execute(erase, []).is_err());
    assert!(hold.place().replaced);

    // The file the other connection has open is no longer the key store, and
    // SQLite refuses to write to it.
    #[cfg(unix)]
    assert!(other.execute(erase, []).is_err());
    assert!(stored(&live)["shared"].is_some());
}

#[test]
fn a_damaged_key_store_is_replaced_whole() {
    let scratch = Scratch::new("destroyed-damaged");
    let damaged = damaged_key(&scratch.0);
    let no_database = scratch.join("text");
    std::fs::write(&no_database, "not a database").unwrap();
    for live in [damaged, no_database] {
        let staged = key_store(&scratch, "staged", &["archived"]);
        let expected = std::fs::read(&staged).unwrap();

        let report = restore(&staged, &live).unwrap();

        assert!(report.replaced, "{report:?}");
        assert_eq!(std::fs::read(&live).unwrap(), expected);
    }
}

#[test]
fn a_key_store_of_an_unknown_format_refuses_before_anything_is_written() {
    let unknown = "UPDATE meta SET value = '9' WHERE key = 'format_version'";
    let scratch = Scratch::new("destroyed-unknown");
    let staged = key_store(&scratch, "staged", &["archived"]);
    let live = key_store(&scratch, "live", &["live"]);
    run_sql(&live, unknown);
    let before = std::fs::read(&live).unwrap();

    let error = restore(&staged, &live).expect_err("an unknown format in place");

    assert!(error.message.contains("move it away"), "{}", error.message);
    assert_eq!(std::fs::read(&live).unwrap(), before);

    let readable = key_store(&scratch, "readable", &["live"]);
    run_sql(&staged, unknown);
    let before = std::fs::read(&readable).unwrap();
    restore(&staged, &readable).expect_err("an unknown format in the archive");
    assert_eq!(std::fs::read(&readable).unwrap(), before);
}

#[test]
fn a_locked_key_store_refuses_and_is_not_taken_for_a_damaged_one() {
    let scratch = Scratch::new("destroyed-locked");
    let staged = key_store(&scratch, "staged", &["archived"]);
    let live = key_store(&scratch, "live", &["live"]);
    let before = stored(&live);
    let writer = Connection::open(&live).unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();

    restore(&staged, &live).expect_err("another writer has the key store");

    drop(writer);
    assert_eq!(stored(&live), before);
}
