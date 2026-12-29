// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a key store that cannot be
//! looked up is a key store failure, never an absent subject key.
//!
//! ## Owns
//! - A key store in a directory that may not be searched
//!
//! ## Does not own
//! - An absent key in a store that is there (`dek_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

#![cfg(unix)]

use crate::dek::{DekProvider, LocalDevKms};
use crate::kms_migrate::install_test_key;
use crate::test_unique::unique;
use clio_types::ErrorCode;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn a_key_store_that_cannot_be_looked_up_is_a_failure() {
    install_test_key();
    let dir = std::env::temp_dir().join(unique("clio-kms-lookup"));
    fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("clio.kms.json");
    let envelope = LocalDevKms::open_persistent(&path)
        .expect("open")
        .encrypt("field", "row", "subject", b"text")
        .expect("seal");
    let mode = |bits| fs::set_permissions(&dir, fs::Permissions::from_mode(bits));
    mode(0o000).expect("close the directory");
    let outcome = LocalDevKms::open_persistent(&path)
        .and_then(|kms| kms.decrypt("field", "row", &envelope))
        .map_err(|error| error.code);
    mode(0o700).expect("open the directory");
    assert_eq!(outcome, Err(ErrorCode::Internal));
    fs::remove_dir_all(&dir).expect("cleanup");
}
