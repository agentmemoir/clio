// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the Postgres store's own space API:
//! reconciling a configured embedding space with the recorded one, and
//! validating a vector's width and model against the active space.
//!
//! ## Owns
//! - The fresh, no-op, refused, and confirmed paths of `apply_configured_space`
//! - `validate_dims` and `validate_model` on a reopened store
//!
//! ## Does not own
//! - Vector DDL and the bootstrap completion marker (`postgres_bootstrap`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::db_url::postgres_url_from_env;
use crate::embedding_space::EmbeddingSpace;
use crate::pg_scoped_schema::ScopedSchema;
use clio_types::ErrorCode;

#[test]
fn current_bootstrap_reopens_the_recorded_space() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&postgres_url_from_env());
    let mut store = schema.open();
    let configured = EmbeddingSpace::new("bootstrap/model", 3072).expect("configured space");
    let adopted = store
        .apply_configured_space(&configured, false)
        .expect("fresh bootstrap adopts its configured space");
    assert!(adopted.switched);
    assert_eq!(adopted.purged_rows, 0);
    drop(store);

    let mut reopened = schema.open();
    assert_eq!(reopened.space(), &configured);
    let unchanged = reopened
        .apply_configured_space(&configured, false)
        .expect("recorded configuration is a no-op");
    assert!(!unchanged.switched);
    assert_eq!(unchanged.from, configured);
    assert_eq!(unchanged.to, configured);
    assert_eq!(unchanged.purged_rows, 0);

    let different = EmbeddingSpace::new("bootstrap/other", 384).expect("different space");
    assert_eq!(
        reopened
            .apply_configured_space(&different, false)
            .expect_err("a current bootstrap is no longer a fresh space")
            .code,
        ErrorCode::ConfigCorrupt
    );
    let switched = reopened
        .apply_configured_space(&different, true)
        .expect("confirmed switch");
    assert!(switched.switched);
    assert_eq!(switched.from, configured);
    assert_eq!(switched.to, different);
    assert_eq!(reopened.space(), &different);
}

#[test]
fn reopened_space_rejects_wrong_vector_identity() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&postgres_url_from_env());
    let mut store = schema.open();
    let configured = EmbeddingSpace::new("bootstrap/model", 768).expect("space");
    store
        .apply_configured_space(&configured, false)
        .expect("adopt configured space");
    drop(store);
    let reopened = schema.open();
    reopened
        .validate_dims(&vec![0.0; 768])
        .expect("active width");
    reopened
        .validate_model("bootstrap/model")
        .expect("active model");
    assert_eq!(
        reopened
            .validate_dims(&[0.0])
            .expect_err("wrong width")
            .code,
        ErrorCode::OutOfRange
    );
    assert_eq!(
        reopened
            .validate_model("foreign/model")
            .expect_err("wrong model")
            .code,
        ErrorCode::InvalidArgument
    );
}
