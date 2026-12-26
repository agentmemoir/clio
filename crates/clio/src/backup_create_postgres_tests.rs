// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the Postgres half of
//! `clio backup create` without a server.
//!
//! ## Owns
//! - A failed dump leaves nothing in the backup directory
//! - A first write between the dump and the key copy gives an archive that
//!   restores
//!
//! ## Does not own
//! - The dump against a live server (see `clio-store`)
//!
//! ## Boundary
//!
//! Keep this file focused on `backup_create_postgres`.

use super::*;
use crate::backup_cli_fixtures::{
    Scratch, ensure_journal, item, run_json_in_with, seed_copy_custody,
};
use clio_store::{LocalDevKms, PostgresStore, ScopedSchema, Store};
use std::sync::Arc;

#[test]
fn a_dump_that_cannot_connect_leaves_nothing_in_the_backup_directory() {
    let scratch = Scratch::new("pg-unreachable");
    let backups = scratch.join("backups");
    let target = ResolvedTarget {
        url: "postgres://127.0.0.1:1/clio".to_owned(),
        backend: "postgres".to_owned(),
        database: "clio".to_owned(),
        display: "clio".to_owned(),
        path: PathBuf::new(),
        kms_path: None,
    };

    let outcome = take_snapshot_postgres(&target, &backups, None, None, None);

    assert!(outcome.is_err(), "there is no server on that port");
    let left = std::fs::read_dir(&backups)
        .expect("read the backup dir")
        .count();
    assert_eq!(left, 0);
}

/// A restore takes the key store exclusively across its load and key swap.
/// Between the dump and the key-store copy that hold must be refused, or the
/// archive could pair rows and keys from two states.
#[test]
fn a_restore_cannot_take_the_key_store_between_the_dump_and_the_key_copy() {
    let _guard = clio_store::lock_pg_test();
    let base = std::env::var("CLIO_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://clio:clio@127.0.0.1:34310/clio".to_owned());
    let scoped = clio_store::ScopedSchema::new(&base);
    let _store = scoped.open();
    let scratch = Scratch::new("create-pg-one-state");
    let kms = scratch.join("kms.db");
    let target = ResolvedTarget {
        url: scoped.url().to_owned(),
        backend: "postgres".to_owned(),
        database: "clio".to_owned(),
        display: "clio".to_owned(),
        path: PathBuf::new(),
        kms_path: Some(kms.clone()),
    };
    let restore_refused = std::cell::Cell::new(None);
    take_snapshot_postgres_with(&target, &scratch.join("backups"), None, None, None, &|| {
        restore_refused.set(Some(clio_store::ExclusiveHold::acquire(&kms).is_err()));
    })
    .expect("the snapshot is taken");
    assert_eq!(restore_refused.get(), Some(true));
}

/// The key of a subject whose first write lands after the dump has no row in
/// the dump, so the archive leaves it out and restores.
#[test]
fn a_first_write_between_the_dump_and_the_key_copy_gives_an_archive_that_restores() {
    let _guard = clio_store::lock_pg_test();
    let base = crate::pg_test_helpers::pg_base_url();
    let (source, restored) = (ScopedSchema::new(&base), ScopedSchema::new(&base));
    let scratch = Scratch::new("create-pg-first-write");
    let (kms, restored_kms) = (scratch.join("kms.db"), scratch.join("restored-kms.db"));
    let open = |schema: &ScopedSchema, kms: &Path| {
        let kms = LocalDevKms::open_persistent(kms).expect("open the key store");
        PostgresStore::open(schema.url(), Arc::new(kms)).expect("open the store")
    };
    let store = open(&source, &kms);
    let write = |id| {
        store
            .create_memory_item(&item(id, "a secret"), "harness")
            .expect("the first write of a subject");
    };
    write("before");
    drop(open(&restored, &restored_kms));
    let target = ResolvedTarget {
        url: source.url().to_owned(),
        backend: "postgres".to_owned(),
        database: "clio".to_owned(),
        display: "clio".to_owned(),
        path: PathBuf::new(),
        kms_path: Some(kms),
    };
    let authority = Some(ensure_journal(&scratch));
    let created = take_snapshot_postgres_with(
        &target,
        &scratch.join("backups"),
        None,
        None,
        authority,
        &|| write("between"),
    )
    .expect("the snapshot is taken");
    seed_copy_custody(&scratch, &created.archive.id, &created.archive.path);

    let restored_kms_path = restored_kms.display().to_string();
    let (code, _, err) = run_json_in_with(
        &scratch,
        &["restore", &created.archive.id, "--yes"],
        &[
            ("CLIO_DATABASE_URL", restored.url()),
            ("CLIO_KMS_FILE", &restored_kms_path),
        ],
    );

    assert_eq!(code, std::process::ExitCode::SUCCESS, "{err}");
    let restored = open(&restored, &restored_kms);
    let read = |id| restored.get_memory_item("demo", id).expect("read an item");
    assert!(read("before").is_some(), "the archived item is back");
    assert!(read("between").is_none(), "the later item is not archived");
}
