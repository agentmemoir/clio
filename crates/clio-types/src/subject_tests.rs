// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the subject-id rule.
//!
//! ## Owns
//! - Coverage for `validate_subject_id`
//!
//! ## Does not own
//! - The records that call it (their own tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{BLIND_INDEX_KEY_SUBJECT, validate_subject_id};
use crate::ErrorCode;

#[test]
fn an_ordinary_subject_id_is_accepted() {
    // A released store may hold a subject that shares the reserved slot's
    // prefix; it must stay erasable.
    for id in [
        "subject-1",
        "alice",
        " padded ",
        "clio_user",
        "__clio_employee_42",
    ] {
        validate_subject_id(id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
    }
}

#[test]
fn an_unerasable_or_reserved_subject_id_is_refused() {
    for id in ["", "   ", "\t\n", BLIND_INDEX_KEY_SUBJECT] {
        let err = validate_subject_id(id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
    }
}
