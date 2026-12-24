// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the key store's bank-slot tag:
//! a read creates nothing, the first write stores one random tag that stays
//! across opens, and the subject count leaves out only this store's bank
//! slots.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::kms_migrate::install_test_key;

fn scratch(tag: &str) -> PathBuf {
    install_test_key();
    let dir = std::env::temp_dir().join(format!("clio-kms-tag-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_read_creates_no_store_and_the_first_write_keeps_one_tag() {
    let dir = scratch("keep");
    let path = dir.join("kms.db");
    let mut db = KmsDb::open(path.clone()).unwrap();
    assert_eq!(db.bank_tag().unwrap(), None);
    assert!(!path.exists(), "reading the tag creates nothing");

    let tag = db.ensure_bank_tag().unwrap();
    assert_eq!(tag.len(), 32, "{tag}");
    assert!(tag.bytes().all(|b| b.is_ascii_hexdigit()), "{tag}");
    assert_eq!(db.ensure_bank_tag().unwrap(), tag);
    drop(db);
    let mut reopened = KmsDb::open(path).unwrap();
    assert_eq!(reopened.bank_tag().unwrap().as_deref(), Some(tag.as_str()));

    let mut other = KmsDb::in_memory().unwrap();
    assert_eq!(other.bank_tag().unwrap(), None);
    assert_ne!(
        other.ensure_bank_tag().unwrap(),
        tag,
        "each store has its own tag"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_subject_count_leaves_out_only_this_stores_bank_slots() {
    let mut db = KmsDb::in_memory().unwrap();
    let key = encode_key(&[3; KEY_LEN]);
    // A subject an earlier build stored with the bank-slot prefix.
    let old = format!("{}bank-a", clio_types::BANK_KEY_SLOT_PREFIX);
    db.insert_if_absent(&old, 1, &key).unwrap();
    assert_eq!(db.subject_count().unwrap(), 1);

    let tag = db.ensure_bank_tag().unwrap();
    db.insert_if_absent(&clio_types::bank_key_slot(&tag, "bank-a"), 1, &key)
        .unwrap();
    db.insert_if_absent("alice", 1, &key).unwrap();
    assert_eq!(db.subject_count().unwrap(), 2, "alice and the old subject");

    let own = clio_types::subject_bank_key_slot(&tag, "bank-a", "alice");
    db.insert_if_absent(&own, 1, &key).unwrap();
    assert_eq!(
        db.subject_count().unwrap(),
        3,
        "the slot bank-a has for alice"
    );
}
