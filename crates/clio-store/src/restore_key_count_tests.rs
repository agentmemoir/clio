// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which keys of the key store in place
//! count as absent from the archive's key store.
//!
//! ## Owns
//! - The count over held, destroyed and missing keys
//! - A key store that does not exist, one that cannot be read, and one of an
//!   unknown format
//!
//! ## Does not own
//! - The notice built from the count (the CLI)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::live_keys_not_in;
use crate::dek::{DekProvider, LocalDevKms};
use crate::test_unique::scratch_dir;

#[test]
fn a_key_counts_when_only_the_key_store_in_place_can_use_it() {
    clio_config::secret_seal::test_key::use_key([7; 32]);
    let dir = scratch_dir("restore-key-count");
    let [live, staged] = ["live", "staged"].map(|name| dir.join(name));
    let archived = LocalDevKms::open_persistent(&staged).unwrap();
    let in_place = LocalDevKms::open_persistent(&live).unwrap();
    for slot in ["both", "destroyed-in-archive", "archive-only"] {
        archived.ensure_dek(slot).unwrap();
    }
    archived.destroy_dek("destroyed-in-archive").unwrap();
    assert_eq!(live_keys_not_in(&staged, &live).unwrap(), 0, "no file yet");

    for slot in ["both", "destroyed-in-archive", "added", "destroyed"] {
        in_place.ensure_dek(slot).unwrap();
    }
    in_place.destroy_dek("destroyed").unwrap();

    assert_eq!(live_keys_not_in(&staged, &live).unwrap(), 2);
    assert_eq!(live_keys_not_in(&live, &live).unwrap(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_key_store_that_cannot_be_read_gives_no_count() {
    let dir = scratch_dir("restore-key-count-unreadable");
    let live = dir.join("live");
    std::fs::write(&live, "not a database").unwrap();
    assert!(live_keys_not_in(&live, &live).is_err());

    clio_config::secret_seal::test_key::use_key([7; 32]);
    let unknown = dir.join("unknown");
    let kms = LocalDevKms::open_persistent(&unknown).unwrap();
    kms.ensure_dek("held").unwrap();
    assert_eq!(live_keys_not_in(&unknown, &unknown).unwrap(), 0);
    rusqlite::Connection::open(&unknown)
        .unwrap()
        .execute(
            "UPDATE meta SET value = '9' WHERE key = 'format_version'",
            [],
        )
        .unwrap();
    assert!(live_keys_not_in(&unknown, &unknown).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
