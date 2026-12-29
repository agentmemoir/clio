// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a file-backed key store whose
//! encryption key file is refused fails a read, instead of reporting the row's
//! content as unavailable, on SQLite and Postgres.
//!
//! ## Owns
//! - The reads, the write and the new key tried under a refused key file
//!
//! ## Does not own
//! - What makes a key file refused (see `clio-config`)
//!
//! ## Boundary
//!
//! A loaded key is cached for the process, so the refusal is real only in a
//! process that has not loaded it: each test reads in a child process of this
//! test binary.
//!
//! Test-only. Never compiled into production builds.

use super::TEST_KEY;
use crate::db_url::postgres_url_from_env;
use crate::dek::{DekProvider, LocalDevKms};
use crate::memtree_model::{MemTreeNodeRecord, MemTreeQuery};
use crate::persona_store::PersonaStore;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::sync_store::SyncStore;
use crate::test_unique::scratch_dir;
use clio_config::secret_key::{KEY_FILE_ENV, KEY_FILE_ONLY_ENV};
use clio_config::secret_seal::test_key;
use clio_types::{AmError, ErrorCode, PersonaPreference, PersonaStableEntry};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const STORE_ENV: &str = "CLIO_TEST_REFUSED_STORE";
const KMS_ENV: &str = "CLIO_TEST_REFUSED_KMS";
const CHILD_TEST: &str = "child_reads_under_a_refused_key_file";

const BANK: &str = "bank-refused-key";
const NODE: &str = "node-refused-key";
const WHY: &str = "why recorded";
const STABLE: &str = "communication_style";
const PREFERENCE: &str = "brevity_affinity";
const EPOCH: &str = "1970-01-01T00:00:00Z";
const FIRST: &str = "2026-01-01T00:00:00Z";
const NEWER: &str = "2026-02-01T00:00:00Z";

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn stable(as_of: &str, context: Option<&str>) -> PersonaStableEntry {
    PersonaStableEntry {
        bank_id: BANK.into(),
        key: STABLE.into(),
        value: "direct".into(),
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: context.map(str::to_owned),
        admission_score: 0.8,
        as_of: as_of.into(),
        valid_until: None,
    }
}

/// A stable entry and a preference with a context, and a node with a gist.
fn seed(store: &(impl Store + PersonaStore)) {
    store
        .put_stable_entry(&stable(FIRST, Some(WHY)), "seed")
        .unwrap();
    let preference = PersonaPreference {
        bank_id: BANK.into(),
        key: PREFERENCE.into(),
        value: 0.5,
        trend: 0.5,
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: Some(WHY.into()),
        admission_score: 0.8,
        as_of: FIRST.into(),
    };
    store.put_preference_state(&preference, "seed").unwrap();
    let node = MemTreeNodeRecord {
        id: NODE.into(),
        bank_id: BANK.into(),
        parent_id: None,
        item_id: None,
        depth: 0,
        interval_start: "100".into(),
        interval_end: "100".into(),
        child_ids: vec![],
        summary_gist: Some(WHY.into()),
        dirty: false,
        generation: 1,
        refreshing: false,
        task_id: None,
        last_error: None,
        created_at: "100".into(),
        updated_at: "100".into(),
    };
    assert!(store.upsert_memtree_node(&node, 0).unwrap());
}

/// The child's checks: every step fails while the key file is refused, and the
/// stored text is all there once the file is owner-only again.
fn check(store: &(impl Store + PersonaStore + SyncStore), kms: &dyn DekProvider) {
    let key_file = PathBuf::from(std::env::var(KEY_FILE_ENV).unwrap());
    let query = MemTreeQuery {
        bank_id: BANK.into(),
        ..MemTreeQuery::default()
    };
    let steps: [(&str, Result<(), AmError>); 6] = [
        (
            "preference",
            store.get_preference(BANK, PREFERENCE).map(drop),
        ),
        (
            "preference feed",
            store.feed_persona_preferences(BANK, EPOCH, 9).map(drop),
        ),
        (
            "stable write",
            store.put_stable_entry(&stable(NEWER, None), "agent"),
        ),
        ("node", store.get_memtree_node(BANK, NODE).map(drop)),
        ("node query", store.query_memtree_nodes(&query).map(drop)),
        ("new key", kms.ensure_dek("subject-without-a-key").map(drop)),
    ];
    let passed: Vec<_> = steps
        .iter()
        .filter(|(_, result)| !matches!(result, Err(e) if e.code == ErrorCode::Internal))
        .collect();
    assert!(passed.is_empty(), "a refused key file passed: {passed:?}");

    set_mode(&key_file, 0o600);
    let current = store.get_persona_document(BANK).unwrap().stable.remove(0);
    assert_eq!(current.context.as_deref(), Some(WHY));
    assert_eq!(current.as_of, FIRST);
    let node = store.get_memtree_node(BANK, NODE).unwrap().unwrap();
    assert_eq!(node.summary_gist.as_deref(), Some(WHY));
}

#[test]
fn child_reads_under_a_refused_key_file() {
    let Ok(target) = std::env::var(STORE_ENV) else {
        return;
    };
    let path = std::env::var(KMS_ENV).unwrap();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::open_persistent(path).unwrap());
    if target.starts_with("postgres") {
        let store = PostgresStore::open(&target, Arc::clone(&kms)).unwrap();
        check(&store, kms.as_ref());
    } else {
        let store = SqliteStore::open(Path::new(&target), Arc::clone(&kms)).unwrap();
        check(&store, kms.as_ref());
    }
}

/// Seed a store whose keys are in a file under `dir`, make the encryption key
/// file readable by others, and run the checks in a child process.
fn refused_key_file<S: Store + PersonaStore>(
    dir: &Path,
    target: &str,
    open: impl FnOnce(Arc<dyn DekProvider>) -> S,
) {
    let key_file = dir.join("clio.key");
    std::fs::write(&key_file, TEST_KEY).unwrap();
    set_mode(&key_file, 0o600);
    let kms_path = dir.join("kms.db");
    test_key::use_key(TEST_KEY);
    seed(&open(Arc::new(
        LocalDevKms::open_persistent(&kms_path).unwrap(),
    )));
    test_key::clear_thread_key();
    set_mode(&key_file, 0o644);

    let module = module_path!().split_once("::").unwrap().1;
    let out = Command::new(std::env::current_exe().unwrap())
        .args([&format!("{module}::{CHILD_TEST}"), "--exact", "--nocapture"])
        .env(STORE_ENV, target)
        .env(KMS_ENV, &kms_path)
        .env(KEY_FILE_ENV, &key_file)
        .env(KEY_FILE_ONLY_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("1 passed"), "no child test ran: {stdout}");
}

#[test]
fn sqlite_a_refused_key_file_fails_the_read() {
    let dir = scratch_dir("clio-refused-key-sqlite");
    let path = dir.join("store.db");
    refused_key_file(&dir, path.to_str().unwrap(), |kms| {
        SqliteStore::open(&path, kms).unwrap()
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn postgres_a_refused_key_file_fails_the_read() {
    let dir = scratch_dir("clio-refused-key-postgres");
    let schema = ScopedSchema::new(&postgres_url_from_env());
    refused_key_file(&dir, schema.url(), |kms| {
        PostgresStore::open(schema.url(), kms).unwrap()
    });
    std::fs::remove_dir_all(dir).unwrap();
}
