// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sealing key-store refusal tests: an
//! erasure through a key store that never sealed the subject refuses before
//! any purge, and the content stays readable through the key store that
//! sealed it, on SQLite and Postgres.
//!
//! ## Owns
//! - The two-key-store erasure scenarios
//!
//! ## Does not own
//! - The refusal itself (`erase_key::require_sealing_key_store`)
//! - The erasure transaction (`sqlite_erase` / `postgres_erase`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_key::ERASE_KEY_STORE_REFUSAL;
use crate::erase_test_support::{memory_item, spec, unique};
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use clio_types::ErrorCode;
use std::sync::Arc;

fn fresh_kms() -> Arc<dyn DekProvider> {
    Arc::new(LocalDevKms::new())
}

/// Write through `sealing`, erase through `other` (same database, empty key
/// store), and check the refusal, the readable content, and a clean erase
/// through the sealing store afterwards.
fn assert_second_key_store_refused(
    sealing: &(impl Store + ComplianceStore),
    other: &dyn ComplianceStore,
    bank: &str,
) {
    let subject = unique("kstore-s");
    let item = unique("kstore-i");
    sealing
        .create_memory_item(&memory_item(bank, &item, &subject), "tester")
        .unwrap();

    let err = other
        .erase_subject(&spec(bank, &subject, &unique("req")))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
    assert_eq!(err.message, ERASE_KEY_STORE_REFUSAL);
    let kept = sealing.get_memory_item(bank, &item).unwrap().expect("item");
    assert_eq!(kept.gist.as_deref(), Some("secret gist text"));
    assert!(!sealing.subject_dek_destroyed(bank, &subject).unwrap());

    sealing
        .erase_subject(&spec(bank, &subject, &unique("req")))
        .unwrap();
    assert!(sealing.subject_dek_destroyed(bank, &subject).unwrap());
    // A retry after the shred stays idempotent through either key store.
    other
        .erase_subject(&spec(bank, &subject, &unique("req")))
        .unwrap();
}

#[test]
fn sqlite_erase_through_a_key_store_that_never_sealed_the_subject_refuses() {
    let dir = std::env::temp_dir().join(format!("clio-kstore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clio.db");
    let sealing = SqliteStore::open(&path, fresh_kms()).unwrap();
    let other = SqliteStore::open(&path, fresh_kms()).unwrap();
    assert_second_key_store_refused(&sealing, &other, &unique("kstore-b"));
    drop((sealing, other));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pg_erase_through_a_key_store_that_never_sealed_the_subject_refuses() {
    let _guard = crate::pg_lock::lock_pg_test();
    let url = crate::db_url::postgres_url_from_env();
    let (sealing, other) = match (
        PostgresStore::open(url.as_str(), fresh_kms()),
        PostgresStore::open(url.as_str(), fresh_kms()),
    ) {
        (Ok(sealing), Ok(other)) => (sealing, other),
        (Err(err), _) | (_, Err(err)) => {
            crate::pg_skip::unreachable_pg_or_skip("pg sealing key-store test", &err);
            return;
        }
    };
    assert_second_key_store_refused(&sealing, &other, &unique("pg-kstore-b"));
}
