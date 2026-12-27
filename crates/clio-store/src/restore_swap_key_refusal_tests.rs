// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that the SQLite swap refuses a bad
//! staged key store, or a key store it cannot hold, before anything changes.
//!
//! ## Owns
//! - The staged-key and key-directory hold refusal assertions
//!
//! ## Does not own
//! - The swap fixtures and outcomes (see `restore_swap_tests`)
//!
//! ## Boundary
//!
//! Keep this file focused on key-store refusals.

use super::tests::{Scratch, damaged_key, populated_store, staged_key, staged_payload};
use super::*;

#[test]
fn a_staged_key_that_is_not_a_key_store_is_refused_before_anything_changes() {
    let scratch = Scratch::new("junk-keys");
    let target = scratch.join("clio.db");
    populated_store(&target, 3);
    let staged = staged_payload(&scratch.0, 5);
    let staged_keys = scratch.fresh("junk-keys.kms.json");
    std::fs::write(&staged_keys, b"this is not a key store").expect("seed the staged key");
    let destination = scratch.join("clio.db.kms.json");
    let before = std::fs::read(&target).expect("read the target");

    let error = swap_sqlite_store(&SwapRequest {
        staged_payload: staged.clone(),
        target: target.clone(),
        key: Some(KeyPlacement {
            staged: staged_keys.clone(),
            destination,
        }),
    })
    .expect_err("a staged key that is not a key store must be refused");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(std::fs::read(&target).expect("read the target"), before);
    assert!(staged.exists(), "nothing was consumed");
    assert!(staged_keys.exists());
}

#[test]
fn a_staged_key_with_the_magic_but_damaged_pages_is_refused_before_anything_changes() {
    let scratch = Scratch::new("damaged-keys");
    let target = scratch.join("clio.db");
    populated_store(&target, 3);
    let staged = staged_payload(&scratch.0, 5);
    let staged_keys = damaged_key(&scratch.0);
    let destination = scratch.join("clio.db.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the live key store");
    let before = std::fs::read(&target).expect("read the target");

    let error = swap_sqlite_store(&SwapRequest {
        staged_payload: staged.clone(),
        target: target.clone(),
        key: Some(KeyPlacement {
            staged: staged_keys.clone(),
            destination: destination.clone(),
        }),
    })
    .expect_err("a damaged key store must be refused");

    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(
        error.message.contains("integrity check"),
        "{}",
        error.message
    );
    assert_eq!(std::fs::read(&target).expect("read the target"), before);
    assert_eq!(
        std::fs::read(&destination).expect("read the live key store"),
        b"the live key store"
    );
    assert!(staged.exists(), "nothing was consumed");
    assert!(staged_keys.exists());
}

/// The database and the key store change together or not at all, so the swap
/// takes the hold on the key store's directory before it replaces the database.
#[test]
fn a_key_directory_that_cannot_be_held_is_refused_before_anything_changes() {
    let scratch = Scratch::new("key-hold");
    let target = scratch.join("clio.db");
    populated_store(&target, 3);
    let live = scratch.join("live");
    std::fs::create_dir(&live).expect("the key store's directory");
    let destination = live.join("clio.kms.json");
    std::fs::write(&destination, b"the live key store").expect("seed the key store");
    // A directory at the lock file's name: it cannot be opened as a lock file.
    let lock = live.join(".clio-publish.lock");
    std::fs::create_dir(&lock).expect("block the lock file");
    let before = std::fs::read(&target).expect("read the target");
    let request = SwapRequest {
        staged_payload: staged_payload(&scratch.0, 5),
        target: target.clone(),
        key: Some(KeyPlacement {
            staged: staged_key(&scratch.0),
            destination: destination.clone(),
        }),
    };

    let error = swap_sqlite_store(&request).expect_err("a swap without the hold is refused");

    assert!(
        error.message.contains(".clio-publish.lock"),
        "{}",
        error.message
    );
    assert_eq!(std::fs::read(&target).expect("read the target"), before);
    let kept = std::fs::read(&destination).expect("read the key store");
    assert_eq!(kept, b"the live key store");
    assert!(request.staged_payload.exists(), "nothing was consumed");

    std::fs::remove_dir(&lock).expect("free the lock file");
    let report = swap_sqlite_store(&request).expect("the same request then completes");
    assert!(report.key_replaced, "{report:?}");
}
