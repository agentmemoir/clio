// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what a restore of one Postgres database tells and does when
//! a second database uses the same key store.
//!
//! ## Owns
//! - The key notice of the plan, with and without `--yes`, and of a dry run
//! - What each database can read after the restore
//! - What a copy of the shared file reads after its database's own restore
//! - What an erasure through one database does to the archives of the other
//! - Which copy an erasure reaches for a key that is not of one bank
//!
//! ## Does not own
//! - The count (`clio-store`'s `restore_key_count`)
//! - The restore of one database alone (`backup_restore_postgres_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::backup_cli_fixtures::{Scratch, item, run_backup, run_json_in_with};
use crate::cli_read_test_support::{call, erase_journal_serial};
use crate::pg_test_helpers::pg_base_url;
use clio_mcp::runtime::{McpOpenOptions, McpState};
use clio_store::{DekProvider, LocalDevKms, PostgresStore, ScopedSchema, Store, lock_pg_test};
use clio_types::Actor;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

/// What a restore says about an archive with the key of an erased subject.
const DENIED_KEY: &str = "usable key material for a currently denied subject";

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

/// The erasure journal of this test process. The erase tool writes it, so the
/// restores of this module read it too.
fn journal() -> String {
    let path = clio_config::resolve_journal_path(&|key: &str| std::env::var(key).ok());
    let path = path.expect("an erasure journal path");
    path.to_str().expect("the path is UTF-8").to_owned()
}

/// One `clio backup` command over `database` and the key store at `keys`.
fn backup(
    scratch: &Scratch,
    database: &ScopedSchema,
    keys: &Path,
    args: &[&str],
) -> (ExitCode, serde_json::Value, String) {
    let (kms, journal) = (keys.to_str().expect("the path is UTF-8"), journal());
    let env = [
        ("CLIO_DATABASE_URL", database.url()),
        ("CLIO_KMS_FILE", kms),
        ("CLIO_ERASURE_JOURNAL_FILE", journal.as_str()),
    ];
    run_json_in_with(scratch, args, &env)
}

/// A new archive of one database, by its id.
fn create(scratch: &Scratch, database: &ScopedSchema, keys: &Path) -> String {
    let (code, created, err) = backup(scratch, database, keys, &["create"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    created["snapshot_id"]
        .as_str()
        .expect("a snapshot id")
        .to_owned()
}

/// Give each database its own copy of the key store at `shared`, then restore an
/// archive of each over its copy.
fn separate(scratch: &Scratch, databases: &[ScopedSchema; 2], shared: &Path) -> [PathBuf; 2] {
    let copies = ["first.kms.db", "second.kms.db"].map(|name| scratch.join(name));
    for copy in &copies {
        std::fs::copy(shared, copy).expect("copy the key store");
    }
    for (database, keys) in databases.iter().zip(&copies) {
        let id = create(scratch, database, keys);
        let (code, _, err) = backup(scratch, database, keys, &["restore", &id, "--yes"]);
        assert_eq!(code, ExitCode::SUCCESS, "{err}");
    }
    copies
}

/// Erase the subject of the item `id` through one database.
fn erase(database: &ScopedSchema, keys: &Path, id: &str) {
    let options = McpOpenOptions {
        backend: "postgres".into(),
        database_url: database.url().to_owned(),
        default_bank: "demo".into(),
        default_actor: Actor::Harness,
        kms_path: Some(keys.to_path_buf()),
        ..McpOpenOptions::default()
    };
    let state = McpState::open_with_effective(&options, &json!({})).expect("open the state");
    let request = json!({
        "request_id": format!("erase-{id}"),
        "subject_id": item(id, "text").subject_id,
        "legal_basis": "GDPR_ART_17",
        "confirm": true,
    });
    let erased = call(&state, "erase_request", request);
    assert_eq!(erased["ok"], json!(true), "{erased}");
}

#[test]
fn a_copy_of_a_shared_key_store_keeps_one_databases_keys_after_its_own_restore() {
    let _guard = lock_pg_test();
    let databases = [(); 2].map(|()| ScopedSchema::new(&pg_base_url()));
    let scratch = Scratch::new("restore-copied-keys");
    let shared = scratch.join("shared.kms.db");
    add(&databases[0], &shared, "first");
    add(&databases[1], &shared, "second");
    let copies = separate(&scratch, &databases, &shared);

    assert!(reads(&databases[0], &copies[0], "first"));
    assert!(reads(&databases[1], &copies[1], "second"));
    assert!(!reads(&databases[0], &copies[1], "first"));
    assert!(!reads(&databases[1], &copies[0], "second"));
}

#[test]
fn a_key_that_two_databases_record_is_erased_in_one_copy_at_a_time() {
    let _serial = erase_journal_serial();
    let _guard = lock_pg_test();
    let databases = [(); 2].map(|()| ScopedSchema::new(&pg_base_url()));
    let scratch = Scratch::new("restore-copied-then-erased");
    let shared = scratch.join("shared.kms.db");
    // The same bank and subject in both databases, one that no earlier run of
    // this test erased.
    let now = std::time::UNIX_EPOCH.elapsed().expect("clock");
    let id = &format!("both-{}", now.as_nanos());
    add(&databases[0], &shared, id);
    add(&databases[1], &shared, id);
    // A key that is not of one bank, of a subject that neither database holds.
    let older = &format!("older-{id}");
    let slot = item(older, "text").subject_id;
    LocalDevKms::open_persistent(&shared)
        .and_then(|kms| kms.ensure_dek(&slot))
        .expect("a shared subject key");
    let copies = separate(&scratch, &databases, &shared);
    let (other, keys) = (&databases[1], &copies[1]);
    let destroyed = |copy: &Path| {
        let kms = LocalDevKms::open_persistent(copy).expect("open the copy");
        kms.dek_destroyed(&slot).expect("read the key")
    };
    assert!(!destroyed(&copies[0]) && !destroyed(keys));
    // An erasure reaches it in one copy, also through a database that holds
    // nothing of the subject.
    erase(other, keys, older);
    assert!(destroyed(keys));
    assert!(!destroyed(&copies[0]));
    let restore = |archive: &str| backup(&scratch, other, keys, &["restore", archive, "--yes"]);
    let before = create(&scratch, other, keys);

    erase(&databases[0], &copies[0], id);

    assert!(reads(other, keys, id));
    for archive in [before.clone(), create(&scratch, other, keys)] {
        let (code, _, err) = restore(&archive);
        assert_eq!(code, ExitCode::from(2), "{err}");
        assert!(err.contains(DENIED_KEY), "{err}");
    }

    erase(other, keys, id);

    assert!(!reads(other, keys, id));
    let (code, _, err) = restore(&create(&scratch, other, keys));
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    let (code, _, err) = restore(&before);
    assert_eq!(code, ExitCode::from(2), "{err}");
    assert!(err.contains(DENIED_KEY), "{err}");
}

#[test]
fn a_restore_names_the_keys_it_removes_from_a_shared_key_store() {
    let _guard = lock_pg_test();
    let [restored, other] = [(); 2].map(|()| ScopedSchema::new(&pg_base_url()));
    let scratch = Scratch::new("restore-shared-keys");
    let keys = scratch.join("shared.kms.db");
    add(&restored, &keys, "archived");
    let run = |args: &[&str]| backup(&scratch, &restored, &keys, args);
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
                  seal; the count is by slot name and leaves out a key that the restore replaces \
                  under the same name";

    let (code, planned, err) = run(&["restore", id, "--dry-run"]);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    assert_eq!(planned["key_store"]["keys_not_in_archive"], 2, "{planned}");
    let (env, cwd) = scratch.targets();
    let mut pairs = env.pairs();
    pairs.push(("CLIO_DATABASE_URL", restored.url()));
    pairs.push(("CLIO_KMS_FILE", keys.to_str().expect("the path is UTF-8")));
    let journal = journal();
    pairs.push(("CLIO_ERASURE_JOURNAL_FILE", journal.as_str()));
    let text = ["restore", id, "--dry-run", "--output", "text"];
    let (code, out, err) = run_backup(&text, &pairs, Ok(cwd), false);
    assert_eq!(code, ExitCode::SUCCESS, "{err}");
    assert!(out.contains(notice), "{out}");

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
