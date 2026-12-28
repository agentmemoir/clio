// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what a restore of one Postgres database tells and does when
//! a second database uses the same key store.
//!
//! ## Owns
//! - The key notice of the plan, with and without `--yes`
//! - What each database can read after the restore
//!
//! ## Does not own
//! - The count (`clio-store`'s `restore_key_count`)
//! - The restore of one database alone (`backup_restore_postgres_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::backup_cli_fixtures::{Scratch, ensure_journal, item, run_json_in_with};
use crate::pg_test_helpers::pg_base_url;
use clio_store::{DekProvider, LocalDevKms, PostgresStore, ScopedSchema, Store, lock_pg_test};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

/// The store of one database over the key store at `keys`.
fn open(database: &ScopedSchema, keys: &Path) -> PostgresStore {
    let kms: Arc<dyn DekProvider> =
        Arc::new(LocalDevKms::open_persistent(keys).expect("open the key store"));
    PostgresStore::open(database.url(), kms).expect("open the store")
}

fn add(database: &ScopedSchema, keys: &Path, id: &str) {
    open(database, keys)
        .create_memory_item(&item(id, "text"), "harness")
        .expect("write an item");
}

/// Whether the store gives the text of the item `id`.
fn reads(database: &ScopedSchema, keys: &Path, id: &str) -> bool {
    matches!(
        open(database, keys).get_memory_item("demo", id),
        Ok(Some(found)) if found.gist.is_some()
    )
}

#[test]
fn a_restore_names_the_keys_it_removes_from_a_shared_key_store() {
    let _guard = lock_pg_test();
    let [restored, other] = [(); 2].map(|()| ScopedSchema::new(&pg_base_url()));
    let scratch = Scratch::new("restore-shared-keys");
    let keys = scratch.join("shared.kms.db");
    add(&restored, &keys, "archived");
    ensure_journal(&scratch);
    let run = |args: &[&str]| {
        let kms = keys.to_str().expect("the path is UTF-8");
        let env = [
            ("CLIO_DATABASE_URL", restored.url()),
            ("CLIO_KMS_FILE", kms),
        ];
        run_json_in_with(&scratch, args, &env)
    };
    let (code, created, err) = run(&["create"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    let id = created["snapshot_id"].as_str().expect("a snapshot id");
    let (_, _, err) = run(&["restore", id]);
    assert!(!err.contains("not in the archive"), "{err}");

    for id in ["other-1", "other-2"] {
        add(&other, &keys, id);
    }
    let notice = "keys in that key store that are not in the archive: 2; the restore removes them, \
                  and another database that uses that key store can then no longer read what they \
                  seal";

    let (code, _, err) = run(&["restore", id]);
    assert_eq!(code, ExitCode::from(2), "no answer to the question: {err}");
    assert!(err.contains(notice), "{err}");
    assert!(reads(&other, &keys, "other-1"), "nothing is replaced yet");

    let (code, _, err) = run(&["restore", id, "--yes"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    assert!(err.contains(notice), "{err}");
    assert!(reads(&restored, &keys, "archived"));
    for id in ["other-1", "other-2"] {
        assert!(!reads(&other, &keys, id), "{id}");
    }
}
