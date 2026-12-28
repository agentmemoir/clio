// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how the keys of the key store in place
//! are counted against the archive's key store.
//!
//! ## Owns
//! - The count over held, destroyed and missing keys
//! - A key store that does not exist, and one that cannot be read
//!
//! ## Does not own
//! - The notice built from the count (the CLI)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{KeyChanges, key_changes};
use crate::dek::{DekProvider, LocalDevKms};
use crate::test_unique::scratch_dir;

#[test]
fn each_key_counts_by_what_the_restore_does_to_it() {
    clio_config::secret_seal::test_key::use_key([7; 32]);
    let dir = scratch_dir("restore-key-count");
    let [live, staged] = ["live", "staged"].map(|name| dir.join(name));
    let archived = LocalDevKms::open_persistent(&staged).unwrap();
    archived.ensure_dek("same").unwrap();
    std::fs::copy(&staged, &live).unwrap();
    for slot in [
        "other-key",
        "destroyed-in-archive",
        "destroyed",
        "archive-only",
    ] {
        archived.ensure_dek(slot).unwrap();
    }
    archived.destroy_dek("destroyed-in-archive").unwrap();
    let missing = key_changes(&staged, &dir.join("missing")).unwrap();
    assert_eq!(missing, KeyChanges::default());

    let in_place = LocalDevKms::open_persistent(&live).unwrap();
    for slot in [
        "other-key",
        "destroyed-in-archive",
        "destroyed",
        "live-only",
        "gone",
    ] {
        in_place.ensure_dek(slot).unwrap();
    }
    in_place.destroy_dek("destroyed").unwrap();
    in_place.destroy_dek("gone").unwrap();

    let expected = KeyChanges {
        not_in_archive: 1,
        replaced: 2,
        stay_destroyed: 1,
    };
    assert_eq!(key_changes(&staged, &live).unwrap(), expected);
    assert_eq!(key_changes(&live, &live).unwrap(), KeyChanges::default());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_key_store_that_cannot_be_read_gives_no_count() {
    let dir = scratch_dir("restore-key-count-unreadable");
    let live = dir.join("live");
    std::fs::write(&live, "not a database").unwrap();
    assert!(key_changes(&live, &live).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
