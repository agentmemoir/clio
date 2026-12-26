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
//! - A first write between the two copies gives an archive that restores
//!
//! ## Does not own
//! - The key-store refusals (`backup_create_cli_key_store_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::take_snapshot_sqlite_with;
use crate::backup_cli::ResolvedTarget;
use crate::backup_cli_fixtures::{
    Scratch, ensure_journal, item, key_store_path, populated_store, run_json_in, seed_copy_custody,
};
use clio_store::{LocalDevKms, SqliteStore, Store};
use std::cell::Cell;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

/// The create target for the store at `store`.
fn target_of(store: &Path) -> ResolvedTarget {
    ResolvedTarget {
        url: store.display().to_string(),
        backend: "sqlite".to_owned(),
        database: "clio.db".to_owned(),
        display: store.display().to_string(),
        path: store.to_path_buf(),
        kms_path: Some(key_store_path(store)),
    }
}

/// The store that holds `store` and its key store.
fn open(store: &Path) -> SqliteStore {
    let kms = LocalDevKms::open_persistent(key_store_path(store)).expect("open the key store");
    SqliteStore::open(store, Arc::new(kms)).expect("open the store")
}

/// A restore takes the store exclusively before it swaps the store file and
/// the key store. Between the payload copy and the key-store copy, that hold
/// must be refused, or the archive could pair a payload from before the
/// restore with a key store from after it.
#[test]
fn a_restore_cannot_take_the_store_between_the_two_copies() {
    let scratch = Scratch::new("create-one-state");
    let store = scratch.join("clio.db");
    populated_store(&store, 2, 1);
    let target = target_of(&store);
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

/// The key of a subject whose first write lands after the payload copy has no
/// row in that copy, so the archive leaves it out and restores.
#[test]
fn a_first_write_between_the_two_copies_gives_an_archive_that_restores() {
    let scratch = Scratch::new("create-first-write");
    let store = scratch.join("clio.db");
    populated_store(&store, 1, 0);
    let authority = Some(ensure_journal(&scratch));
    let created = take_snapshot_sqlite_with(
        &target_of(&store),
        &scratch.join("backups"),
        None,
        None,
        authority,
        &|| {
            open(&store)
                .create_memory_item(&item("between", "a secret"), "harness")
                .expect("the first write of a subject");
        },
    )
    .expect("the snapshot is taken");
    seed_copy_custody(&scratch, &created.archive.id, &created.archive.path);

    let (code, _, err) = run_json_in(&scratch, &["restore", &created.archive.id, "--yes"]);

    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    let restored = open(&store);
    let read = |id| restored.get_memory_item("demo", id).expect("read an item");
    assert!(read("item-0000").is_some(), "the archived item is back");
    assert!(read("between").is_none(), "the later item is not archived");
}
