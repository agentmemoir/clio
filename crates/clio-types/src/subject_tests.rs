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

use super::{RESERVED_SUBJECT_PREFIX, validate_subject_id};
use crate::ErrorCode;

#[test]
fn an_ordinary_subject_id_is_accepted() {
    for id in ["subject-1", "alice", " padded ", "clio_user", "_clio_x"] {
        validate_subject_id(id).unwrap_or_else(|e| panic!("{id:?}: {}", e.message));
    }
}

#[test]
fn an_unerasable_or_reserved_subject_id_is_refused() {
    let reserved = format!("{RESERVED_SUBJECT_PREFIX}lexical_blind_index_v1");
    for id in ["", "   ", "\t\n", reserved.as_str()] {
        let err = validate_subject_id(id).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{id:?}");
    }
}
