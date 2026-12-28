// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests which keys a key store holds after `clio backup restore`,
//! on SQLite and on Postgres.
//!
//! ## Owns
//! - A key that only another database uses, and a key destroyed after the archive
//! - The counts a dry run gives for both
//!
//! ## Does not own
//! - The rule for each slot (`clio-store`'s `restore_key_merge`)
//! - The questions and texts around a shared key store
//!   (`backup_restore_report_shared_keys_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::backup_cli_fixtures::{Scratch, item, run_json_in_with};
use crate::pg_test_helpers::pg_base_url;
use clio_store::{
    DekProvider, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store, lock_pg_test,
};
use serde_json::json;
use std::process::ExitCode;
use std::sync::Arc;

/// A slot no database records, as the shared key of a subject can be.
const DESTROYED: &str = "subject-destroyed-later";

/// Restore the first of two databases that use one key store. `open` opens a
/// database, by its index, over that key store.
fn restore_the_first(
    scratch: &Scratch,
    env: &[(&str, &str)],
    open: impl Fn(usize, Arc<dyn DekProvider>) -> Box<dyn Store>,
) {
    let path = scratch.join("shared.kms.db");
    let keys = || LocalDevKms::open_persistent(&path).expect("open the key store");
    let add = |index, id| {
        open(index, Arc::new(keys()))
            .create_memory_item(&item(id, "text"), "harness")
            .expect("write an item");
    };
    let mut env = env.to_vec();
    env.push(("CLIO_KMS_FILE", path.to_str().expect("the path is UTF-8")));
    let run = |args: &[&str]| {
        let (code, payload, err) = run_json_in_with(scratch, args, &env);
        assert_eq!(code, ExitCode::SUCCESS, "{err}");
        payload
    };
    add(0, "archived");
    keys().ensure_dek(DESTROYED).expect("a shared subject key");
    let created = run(&["create"]);
    let id = created["snapshot_id"].as_str().expect("a snapshot id");
    add(1, "other");
    keys().destroy_dek(DESTROYED).expect("destroy the key");

    let planned = run(&["restore", id, "--dry-run"]);
    assert_eq!(planned["key_store"]["keys_not_in_archive"], json!(1));
    assert_eq!(planned["key_store"]["keys_replaced"], json!(0));
    assert_eq!(planned["key_store"]["keys_stay_destroyed"], json!(1));
    let restored = run(&["restore", id, "--yes"]);

    assert_eq!(restored["key_store"]["replaced"], json!(true), "{restored}");
    assert!(keys().dek_destroyed(DESTROYED).expect("read the key"));
    for (index, id) in [(0, "archived"), (1, "other")] {
        let found = open(index, Arc::new(keys())).get_memory_item("demo", id);
        let found = found.expect("read the item").expect("the item is there");
        assert!(found.gist.is_some(), "{id}");
    }
}

#[test]
fn a_sqlite_restore_keeps_other_keys_and_destroyed_ones_stay_destroyed() {
    let scratch = Scratch::new("restore-kept-keys-sqlite");
    restore_the_first(&scratch, &[], |index, keys| {
        let path = scratch.join(["clio.db", "other.db"][index]);
        Box::new(SqliteStore::open(&path, keys).expect("open the store"))
    });
}

#[test]
fn a_postgres_restore_keeps_other_keys_and_destroyed_ones_stay_destroyed() {
    let _guard = lock_pg_test();
    let databases = [(); 2].map(|()| ScopedSchema::new(&pg_base_url()));
    let scratch = Scratch::new("restore-kept-keys-pg");
    let env = [("CLIO_DATABASE_URL", databases[0].url())];
    restore_the_first(&scratch, &env, |index, keys| {
        Box::new(PostgresStore::open(databases[index].url(), keys).expect("open the store"))
    });
}
