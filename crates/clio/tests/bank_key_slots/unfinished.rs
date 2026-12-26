// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a caller is told when an erasure stops
//! before the key of the bank is destroyed.
//!
//! ## Owns
//! - The exit code of `clio erase` and `clio compliance request-retry` for it
//! - The answer of the `erase_request` tool for it
//!
//! ## Does not own
//! - Which key an erasure destroys (`first_write`, `released`)
//! - The reason text of a stopped erasure (`clio-compliance`)
//!
//! ## Boundary
//!
//! Changes to how an unfinished erasure is reported should normally require
//! changes here.
//!
//! Keep this module focused on the unfinished erasure.

use crate::site::{A, Backend, SUBJECT, on_postgres};
use serde_json::json;

/// The key store refuses to destroy a key.
const STUCK: &str = "CREATE TRIGGER stuck BEFORE UPDATE OF key_b64 ON slots
     WHEN NEW.key_b64 IS NULL
     BEGIN SELECT RAISE(ABORT, 'the key store is stuck'); END";

/// While the key store cannot destroy the key, no command and no tool reports
/// the erasure as done. The same request finishes once the key store works
/// again.
fn a_failing_key_destroy_is_not_reported_as_done(backend: Backend) {
    let site = backend.site("unfinished");
    site.write(A);
    site.execute_on_keys(STUCK);

    let erase = [
        "erase",
        "--subject",
        SUBJECT,
        "--basis",
        "gdpr-art-17",
        "--request",
        "owner",
        "--confirm",
        "--actor",
        "harness",
        "--bank",
        A,
    ];
    let retry = [
        "compliance",
        "request-retry",
        "--request-id",
        "owner",
        "--subject-id",
        SUBJECT,
        "--legal-basis",
        "gdpr-art-17",
        "--confirm",
        "--actor",
        "harness",
        "--bank",
        A,
    ];
    for args in [&erase[..], &retry[..]] {
        let output = site.run(args);
        let answer = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(1), "{args:?}: {answer}");
        assert!(
            answer.contains("the key store is stuck"),
            "{args:?}: {answer}"
        );
        assert!(!answer.contains(r#""ok":true"#), "{args:?}: {answer}");
    }
    let bound = site.erase_bound_to(A);
    assert_eq!(bound["ok"], json!(false), "{bound}");
    assert!(bound["unfinished_reason"].is_string(), "{bound}");

    site.execute_on_keys("DROP TRIGGER stuck");
    site.erase_as_owner(A);
    assert!(!site.reads(A));
}

#[test]
fn sqlite_a_failing_key_destroy_is_not_reported_as_done() {
    a_failing_key_destroy_is_not_reported_as_done(Backend::Sqlite);
}

#[test]
fn postgres_a_failing_key_destroy_is_not_reported_as_done() {
    on_postgres(a_failing_key_destroy_is_not_reported_as_done);
}
