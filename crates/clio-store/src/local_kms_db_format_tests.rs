// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the key-store format step: a
//! store of the released format reads as it is, and the first write raises it to
//! the current format, which the released reader refuses.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::kms_migrate::install_test_key;

fn format_version(path: &Path) -> String {
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT value FROM meta WHERE key = 'format_version'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn a_released_store_keeps_its_format_until_the_first_write() {
    install_test_key();
    let dir = std::env::temp_dir().join(format!("clio-kms-format-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("kms.db");
    let mut db = KmsDb::open(path.clone()).unwrap();
    db.insert_if_absent("s", 1, &encode_key(&[1u8; KEY_LEN]))
        .unwrap();
    drop(db);
    assert_eq!(format_version(&path), "3", "a store this Clio creates");
    // A store the last release wrote.
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE meta SET value = '2' WHERE key = 'format_version'",
            [],
        )
        .unwrap();

    let mut db = KmsDb::open(path.clone()).unwrap();
    assert!(db.get("s").unwrap().is_some(), "the released format reads");
    assert_eq!(format_version(&path), "2", "a read leaves the format");
    db.insert_if_absent("t", 1, &encode_key(&[2u8; KEY_LEN]))
        .unwrap();
    assert_eq!(format_version(&path), "3", "a write raises it first");
    let _ = std::fs::remove_dir_all(dir);
}
