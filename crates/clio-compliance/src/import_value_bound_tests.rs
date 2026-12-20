// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the bundle value bound: a source holding more
//! JSON values than an HTTP body may hold is refused before it is parsed, with
//! a message that names no cap, and a source at the bound is not refused for its
//! value count.
//!
//! ## Owns
//! - The value-count refusal and its message
//!
//! ## Does not own
//! - The byte cap (see `import_read_bound_tests.rs`)
//! - Bundle parsing or checksum validation (see `import_tests.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use clio_types::{ErrorCode, MAX_BODY_VALUES};

use crate::import::import;
use crate::import_fixture::{Harness, TempBundle, unique};

/// The message a source holding too many JSON values is refused with.
const TOO_MANY_VALUES: &str = "bundle source holds too many JSON values";

/// A temporary source file removed on drop.
fn write_source(name: &str, bytes: &[u8]) -> TempBundle {
    let path = std::env::temp_dir().join(unique(name));
    std::fs::write(&path, bytes).unwrap();
    TempBundle(path)
}

/// A JSON array of `values` zeros, which holds `values + 1` by the count.
fn zeros(values: usize) -> String {
    format!("[{}0]", "0,".repeat(values - 1))
}

/// The refusal `import` reports for `source`, as its code and message.
fn refusal(h: &Harness, source: &str) -> (ErrorCode, String) {
    let err = import(&h.args(&h.ctx(), h.policy(), source, true, false, None))
        .expect_err("the source is refused");
    (err.code, err.message)
}

#[test]
fn source_over_the_value_bound_is_refused_before_parse() {
    let h = Harness::new();
    let source = write_source("am-import-values-over", zeros(MAX_BODY_VALUES).as_bytes());

    assert_eq!(
        refusal(&h, source.path()),
        (ErrorCode::InvalidArgument, TOO_MANY_VALUES.to_owned())
    );
}

#[test]
fn source_at_the_value_bound_is_not_refused_for_its_count() {
    let h = Harness::new();
    let source = write_source("am-import-values-at", zeros(MAX_BODY_VALUES - 1).as_bytes());

    let (_, message) = refusal(&h, source.path());
    assert_ne!(
        message, TOO_MANY_VALUES,
        "a source at the bound reaches the parse"
    );
}
