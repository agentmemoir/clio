// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which keys a key store holds after a
//! restore puts an archive's key store into it.
//!
//! ## Owns
//! - The rule for each slot, the slot tag, and the format version
//! - The key stores in place that are replaced, and the ones that refuse
//! - The report of a write that fails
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

fn stored(path: &Path) -> Slots {
    slots(&Connection::open(path).unwrap()).unwrap()
}

fn restore(staged: &Path, live: &Path) -> Result<KeySwapReport, AmError> {
    let key = KeyPlacement {
        staged: staged.to_path_buf(),
        destination: live.to_path_buf(),
    };
    KeyStoreHold::take(&key).map(|hold| hold.place())
}

#[test]
fn each_slot_keeps_or_takes_its_key_by_one_rule() {
    let scratch = Scratch::new("merge-rule");
    let in_archive = ["archive-only", "both", "destroyed-in-archive", "destroyed"];
    let staged = key_store(&scratch, "staged", &in_archive);
    destroy(&staged, "destroyed-in-archive");
    let in_place = ["live-only", "both", "destroyed-in-archive", "destroyed"];
    let live = key_store(&scratch, "live", &in_place);
    destroy(&live, "destroyed");
    let (archive, before) = (stored(&staged), stored(&live));

    let report = restore(&staged, &live).unwrap();

    assert!(report.replaced && !report.is_partial(), "{report:?}");
    let after = stored(&live);
    assert_eq!(after["live-only"], before["live-only"]);
    assert_eq!(after["archive-only"], archive["archive-only"]);
    assert_ne!(archive["both"], before["both"]);
    assert_eq!(after["both"], archive["both"]);
    assert_eq!(after["destroyed-in-archive"].1, None);
    assert_eq!(after["destroyed"].1, None);
    assert_eq!(after.len(), 5);
}

#[test]
fn the_slot_tag_is_the_archives_when_it_has_one() {
    for (archived, in_place, expected) in [
        (Some("a"), Some("b"), Some("a")),
        (Some("a"), None, Some("a")),
        (None, Some("b"), Some("b")),
        (None, None, None),
    ] {
        let scratch = Scratch::new("merge-tag");
        let staged = key_store(&scratch, "staged", &["archived"]);
        let live = key_store(&scratch, "live", &["live"]);
        for (path, tag) in [(&staged, archived), (&live, in_place)] {
            if let Some(tag) = tag {
                set_tag(path, tag);
            }
        }

        restore(&staged, &live).unwrap();

        assert_eq!(meta(&live, "bank_slot_tag").as_deref(), expected);
    }
}

#[test]
fn a_key_store_of_the_released_format_moves_to_the_current_one() {
    let scratch = Scratch::new("merge-format");
    let staged = key_store(&scratch, "staged", &["archived"]);
    let live = key_store(&scratch, "live", &["live"]);
    run_sql(
        &live,
        "UPDATE meta SET value = '2' WHERE key = 'format_version'",
    );

    restore(&staged, &live).unwrap();

    assert_eq!(meta(&live, "format_version").as_deref(), Some("3"));
    assert_eq!(stored(&live).len(), 2);
}

#[test]
fn a_damaged_key_store_is_replaced_whole() {
    let scratch = Scratch::new("merge-damaged");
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
    let scratch = Scratch::new("merge-unknown");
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
    let scratch = Scratch::new("merge-locked");
    let staged = key_store(&scratch, "staged", &["archived"]);
    let live = key_store(&scratch, "live", &["live"]);
    let before = stored(&live);
    let writer = Connection::open(&live).unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();

    restore(&staged, &live).expect_err("another writer has the key store");

    drop(writer);
    assert_eq!(stored(&live), before);
}

#[test]
fn a_write_that_fails_is_reported_and_changes_no_key() {
    let scratch = Scratch::new("merge-failed");
    let staged = key_store(&scratch, "staged", &["a", "b"]);
    let live = key_store(&scratch, "live", &["live"]);
    // The second archived slot fails, after the first one was written.
    run_sql(
        &live,
        "CREATE TRIGGER refuse BEFORE INSERT ON slots WHEN NEW.subject_id = 'b'
         BEGIN SELECT RAISE(ABORT, 'refused here'); END;",
    );
    let before = stored(&live);

    let report = restore(&staged, &live).unwrap();

    assert!(!report.replaced, "{report:?}");
    let failure = report.failure.unwrap();
    assert!(failure.contains("was not changed"), "{failure}");
    assert_eq!(stored(&live), before);
}

#[test]
fn the_debug_form_names_no_slot() {
    let scratch = Scratch::new("merge-debug");
    let staged = key_store(&scratch, "staged", &["a-person"]);
    let live = key_store(&scratch, "live", &[]);
    assert!(KeyMerge::prepare(&staged, &live).unwrap().is_none());
    let live = key_store(&scratch, "live", &["live"]);
    let merge = KeyMerge::prepare(&staged, &live).unwrap().unwrap();
    assert_eq!(format!("{merge:?}"), "KeyMerge(1)");
}
