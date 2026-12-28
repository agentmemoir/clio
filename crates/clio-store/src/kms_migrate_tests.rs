// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the stored value shape in
//! `kms_migrate`.
//!
//! ## Owns
//! - The wrap and unwrap round trip, and the refusal of a value that is not
//!   sealed
//!
//! ## Does not own
//! - The envelope itself (see `clio-config`'s `secret_seal_tests`)
//! - How rows hold the value (see `local_kms_db_envelope_tests`)
//!
//! ## Boundary
//!
//! Changes to what a stored slot value looks like should normally require
//! changes here. Changes to the schema should not.
//!
//! Keep this module focused on stored value shape tests.

use super::{install_test_key, unwrap_key_b64, wrap_key_b64};
use clio_types::ErrorCode;

#[test]
fn a_wrapped_key_is_sealed_and_opens_to_the_same_text() {
    install_test_key();
    let stored = wrap_key_b64("a2V5").expect("wrap");
    assert!(
        clio_config::secret_seal::is_sealed(&stored),
        "stored: {stored}"
    );
    assert_eq!(unwrap_key_b64(&stored).expect("unwrap").as_str(), "a2V5");
}

#[test]
fn a_value_that_is_not_sealed_is_refused() {
    let error = unwrap_key_b64("a2V5").expect_err("a plain value is refused");
    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
}
