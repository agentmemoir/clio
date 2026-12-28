// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the rows that hold persona content or
//! an attribute value of a bank.
//!
//! ## Owns
//! - One row with content and its blanked form, for each kind of row
//!
//! ## Does not own
//! - The erasure that blanks the rows (`bank_values_fixtures`)
//!
//! ## Boundary
//!
//! A new kind of row should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use super::holds_bank_value;

#[test]
fn a_row_with_content_holds_a_value_and_a_blanked_one_does_not() {
    let observed = r#"{"attr_key":"tone","observed_value":0.5}"#;
    let persona = r#"{"entity_kind":"persona","content":"x"}"#;
    let (persona_kind, observe) = (Some("persona"), Some("continuous_observe"));
    for (table, row, holds) in [
        ("persona_stable_entries", [Some("bank"); 3], true),
        ("continuous_state", [Some("bank"); 3], true),
        ("sync_mutations", [persona_kind, None, Some("sealed")], true),
        ("sync_mutations", [persona_kind, None, None], false),
        (
            "sync_mutations",
            [persona_kind, None, Some(r#"{"erased":true}"#)],
            false,
        ),
        (
            "sync_mutations",
            [Some("item"), None, Some("sealed")],
            false,
        ),
        ("sync_dead_letter", [None, None, Some(persona)], true),
        (
            "sync_dead_letter",
            [None, None, Some(r#"{"erased":true}"#)],
            false,
        ),
        ("sync_conflicts", [persona_kind, None, Some("tone")], true),
        (
            "sync_conflicts",
            [persona_kind, None, Some("[erased]")],
            false,
        ),
        ("audit_events", [observe, None, Some(observed)], true),
        (
            "audit_events",
            [Some("correct"), None, Some(observed)],
            true,
        ),
        (
            "audit_events",
            [Some("correct"), Some("item"), Some(observed)],
            false,
        ),
        (
            "audit_events",
            [observe, None, Some(r#"{"attr_key":"tone"}"#)],
            false,
        ),
        (
            "audit_events",
            [Some("persona_put"), None, Some(observed)],
            false,
        ),
    ] {
        assert_eq!(holds_bank_value(table, row), holds, "{table} {row:?}");
    }
}
