// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for unit-testing the local dev-KMS path resolver:
//! the memory short-circuit, the `CLIO_KMS_FILE` override, and the per-backend
//! fallback shapes.
//!
//! ## Owns
//! - Each precedence tier and its first-match-wins ordering
//! - The SQLite-sibling and Postgres per-database fallback shapes
//! - The refusals of a relative or legacy shared Postgres key store
//!
//! ## Does not own
//! - The resolver implementation (see `kms_path`)
//! - Key-store reading/writing (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when the key-store path shape changes; they never change the
//! implementation.
//!
//! Keep this module focused on resolver unit behavior.

use super::*;

/// Build an injected environment lookup from key/value pairs.
fn env(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> + 'static {
    let pairs: Vec<(&'static str, &'static str)> = pairs.to_vec();
    move |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| (*v).to_owned())
    }
}

fn none(_: &str) -> Option<String> {
    None
}

/// The resolved path, for a lookup that must resolve one.
fn path<F: Fn(&str) -> Option<String>>(get: &F, url: &str) -> Option<PathBuf> {
    resolve_kms_path(get, crate::db_path::infer_backend(url), url)
        .expect("the key-store path resolves")
}

/// The file name of the per-database store a Postgres address resolves to.
fn postgres_store_name<F: Fn(&str) -> Option<String>>(get: &F, url: &str) -> String {
    path(get, url)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .expect("a Postgres address has a key store")
}

/// A fresh, empty scratch directory for the tests that look at the disk.
fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir =
        std::env::temp_dir().join(format!("am-kms-path-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

#[test]
fn memory_target_has_no_persistent_key_store() {
    assert_eq!(path(&none, "sqlite::memory:"), None);
}

#[test]
fn empty_target_has_no_persistent_key_store() {
    assert_eq!(path(&none, "   "), None);
}

#[test]
fn explicit_env_path_wins_for_sqlite_and_postgres() {
    let get = env(&[("CLIO_KMS_FILE", "/keys/clio.kms.json")]);
    assert_eq!(
        path(&get, "./data/clio.db"),
        Some(PathBuf::from("/keys/clio.kms.json"))
    );
    assert_eq!(
        path(&get, "postgres://u:p@h/db"),
        Some(PathBuf::from("/keys/clio.kms.json"))
    );
}

#[test]
fn sqlite_file_uses_a_sibling_key_store() {
    assert_eq!(
        path(&none, "/data/clio.db"),
        Some(PathBuf::from("/data/clio.db.kms.json"))
    );
}

#[test]
fn sqlite_relative_path_stays_relative() {
    assert_eq!(
        path(&none, "clio.db"),
        Some(PathBuf::from("clio.db.kms.json"))
    );
}

#[test]
fn postgres_uses_a_per_database_file_in_the_data_directory() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let resolved = path(&get, "postgres://u:p@h/db").expect("a key store");
    assert_eq!(resolved.parent(), Some(std::path::Path::new("/data")));
    let name = resolved.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("clio.pg-") && name.ends_with(".kms.json"),
        "{name}"
    );
    let home = env(&[("HOME", "/home/u")]);
    assert_eq!(
        path(&home, "postgres://u:p@h/db").and_then(|p| p.parent().map(PathBuf::from)),
        Some(PathBuf::from("/home/u/.local/share/clio"))
    );
}

#[test]
fn two_postgres_databases_get_two_key_stores() {
    let get = env(&[("HOME", "/home/u")]);
    let one = path(&get, "postgres://u:p@h:5432/db_one");
    let two = path(&get, "postgres://u:p@h:5432/db_two");
    let other_host = path(&get, "postgresql://other:x@elsewhere:6543/db_one");
    let other_port = path(&get, "postgres://u:p@h:6543/db_one");
    assert_ne!(one, two);
    assert_ne!(one, other_host);
    assert_ne!(one, other_port);
}

#[test]
fn one_postgres_database_keeps_one_key_store_across_spellings() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let name = postgres_store_name(&get, "postgres://u:p@h:5432/db");
    for spelling in [
        "postgres://u:p@h/db",
        "postgresql://u:p@h/db",
        "postgres://other:different@H:5432/db",
        "postgres://h/db?sslmode=require",
    ] {
        assert_eq!(postgres_store_name(&get, spelling), name, "{spelling}");
    }
}

#[test]
fn postgres_store_name_holds_no_credential() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let name = postgres_store_name(&get, "postgres://alice:topsecret@h/db");
    assert!(
        !name.contains("alice") && !name.contains("topsecret"),
        "{name}"
    );
}

#[test]
fn postgres_without_a_data_directory_is_refused() {
    let error = resolve_kms_path(&none, "postgres", "postgresql://u:p@h/db")
        .expect_err("a key store in the working directory is refused");
    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
    assert!(error.message.contains("CLIO_KMS_FILE"), "{}", error.message);
}

#[test]
fn postgres_with_a_relative_data_directory_is_refused() {
    let get = env(&[("CLIO_DATA_DIR", "rel/dir")]);
    let error = resolve_kms_path(&get, "postgres", "postgres://u:p@h/db")
        .expect_err("a relative key store is refused");
    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
    assert!(error.message.contains("CLIO_KMS_FILE"), "{}", error.message);
}

#[test]
fn a_shared_store_from_an_earlier_version_is_not_left_behind() {
    let dir = scratch("legacy");
    std::fs::write(dir.join(KMS_FILE_NAME), b"").expect("legacy store");
    let data_dir = dir.to_string_lossy().into_owned();
    let get = move |key: &str| (key == "CLIO_DATA_DIR").then(|| data_dir.clone());
    let error = resolve_kms_path(&get, "postgres", "postgres://u:p@h/db")
        .expect_err("the shared store must be chosen explicitly");
    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
    assert!(error.message.contains(KMS_FILE_ENV), "{}", error.message);
    assert!(error.message.contains(KMS_FILE_NAME), "{}", error.message);
    let own = dir.join(format!(
        "clio.pg-{}{KMS_SIBLING_SUFFIX}",
        postgres_store_id("postgres://u:p@h/db")
    ));
    std::fs::write(&own, b"").expect("own store");
    assert_eq!(path(&get, "postgres://u:p@h/db"), Some(own));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blank_explicit_env_is_ignored() {
    let get = env(&[("CLIO_KMS_FILE", "   "), ("CLIO_DATA_DIR", "/data")]);
    assert_eq!(
        path(&get, "postgres://u:p@h/db").and_then(|p| p.parent().map(PathBuf::from)),
        Some(PathBuf::from("/data"))
    );
}

#[test]
fn a_database_named_by_its_user_gets_its_own_key_store() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let alice = postgres_store_name(&get, "postgres://alice:p@h:5432");
    let bob = postgres_store_name(&get, "postgres://bob:p@h:5432");
    assert_ne!(alice, bob, "databases alice and bob share no store");
    assert_eq!(alice, postgres_store_name(&get, "postgres://x:y@h/alice"));
}

#[test]
fn the_key_store_follows_the_database_the_driver_reaches() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let one = postgres_store_name(&get, "postgres://u:p@h/db_one");
    let two = postgres_store_name(&get, "postgres://u:p@h/db_two");
    assert_eq!(
        postgres_store_name(&get, "postgres://u:p@h/db_one?dbname=db_two"),
        two
    );
    assert_eq!(postgres_store_name(&get, "postgres://u:p@h/db%5Fone"), one);
    assert_ne!(
        postgres_store_name(&get, "postgres://u:p@h/db_one?port=6543"),
        one
    );
    assert_ne!(
        postgres_store_name(&get, "postgres:///db_one?host=/tmp"),
        postgres_store_name(&get, "postgres:///db_one?host=/var/run/postgresql")
    );
}

#[test]
fn a_postgres_key_value_address_keeps_its_key_store_in_the_data_directory() {
    let get = env(&[("CLIO_DATA_DIR", "/data")]);
    let resolved = resolve_kms_path(
        &get,
        "postgres",
        "host=h user=u password=topsecret dbname=db",
    )
    .expect("a key/value address resolves")
    .expect("a key store");
    assert_eq!(resolved.parent(), Some(std::path::Path::new("/data")));
    let name = resolved.file_name().unwrap().to_string_lossy().into_owned();
    assert!(!name.contains("topsecret"), "{name}");
    assert_eq!(name, postgres_store_name(&get, "postgres://u:x@h/db"));
}
