// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of removing a key-store slot:
//! the row and its name leave a file-backed store, a store file that does not
//! exist yet stays absent, and other slots are untouched.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::kms_migrate::install_test_key;

#[test]
fn a_removed_slot_leaves_the_store_and_other_slots_stay() {
    install_test_key();
    let dir = std::env::temp_dir().join(format!("clio-kms-remove-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("kms.db");
    let mut db = KmsDb::open(path.clone()).unwrap();
    db.remove("belief:likes tea").unwrap();
    assert!(
        !path.exists(),
        "removing from an absent store creates nothing"
    );

    db.insert_if_absent("belief:likes tea", 1, &encode_key(&[7; KEY_LEN]))
        .unwrap();
    db.insert_if_absent("alice", 1, &encode_key(&[8; KEY_LEN]))
        .unwrap();
    db.shred("bob").unwrap();
    db.remove("belief:likes tea").unwrap();
    db.remove("bob").unwrap();
    assert_eq!(db.get("belief:likes tea").unwrap(), None);
    assert_eq!(
        db.get("bob").unwrap(),
        None,
        "a destroyed slot can be removed too"
    );
    assert!(db.get("alice").unwrap().is_some());
    drop(db);
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        !bytes.windows(9).any(|w| w == b"likes tea"),
        "the freed name is overwritten"
    );
    let _ = std::fs::remove_dir_all(dir);
}
