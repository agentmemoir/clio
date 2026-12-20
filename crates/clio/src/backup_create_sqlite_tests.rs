// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a SQLite create holds the store across both of its
//! copies, so the payload and the key store come from one store state.
//!
//! ## Owns
//! - Coverage for the store hold in `take_snapshot_sqlite_with`
//!
//! ## Does not own
//! - The key-store refusals (`backup_create_cli_key_store_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::take_snapshot_sqlite_with;
use crate::backup_cli::ResolvedTarget;
use crate::backup_cli_fixtures::{Scratch, key_store_path, populated_store};
use std::cell::Cell;

/// A restore takes the store exclusively before it swaps the store file and
/// the key store. Between the payload copy and the key-store copy, that hold
/// must be refused, or the archive could pair a payload from before the
/// restore with a key store from after it.
#[test]
fn a_restore_cannot_take_the_store_between_the_two_copies() {
    let scratch = Scratch::new("create-one-state");
    let store = scratch.join("clio.db");
    populated_store(&store, 2, 1);
    let target = ResolvedTarget {
        url: store.display().to_string(),
        backend: "sqlite".to_owned(),
        database: "clio.db".to_owned(),
        display: store.display().to_string(),
        path: store.clone(),
        kms_path: Some(key_store_path(&store)),
    };
    let restore_refused = Cell::new(None);
    let created =
        take_snapshot_sqlite_with(&target, &scratch.join("backups"), None, None, None, &|| {
            restore_refused.set(Some(clio_store::ExclusiveHold::acquire(&store).is_err()));
        })
        .expect("the snapshot is taken");
    assert_eq!(
        restore_refused.get(),
        Some(true),
        "a restore's exclusive hold is refused while the create holds the store"
    );
    assert!(
        created.archive.path.is_file(),
        "the archive is written once both copies are taken"
    );
    assert!(
        clio_store::ExclusiveHold::acquire(&store).is_ok(),
        "the hold is released when the create returns"
    );
}
