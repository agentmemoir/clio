// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the registry records of the compliance list verbs.
//!
//! ## Owns
//! - The tool, flags, and section each list record binds
//!
//! ## Does not own
//! - The verbs' behavior (`compliance_read_cli_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a list record's tool or flags change.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::cli_command_spec::Section;

#[test]
fn each_list_record_binds_its_tool_and_page_flags() {
    for (record, tool, required) in [
        (COMPLIANCE_REQUEST_LIST, "subject_request_list", &[][..]),
        (COMPLIANCE_ERASURE_LIST, "erasure_list", &[]),
        (COMPLIANCE_SUBJECT_LIST, "subject_list", &[]),
        (COMPLIANCE_SUBJECT_BANKS, "subject_banks", &["subject-id"]),
    ] {
        assert_eq!(record.tool, Some(tool), "{}", record.name);
        assert_eq!(record.required_flags(), required, "{}", record.name);
        assert_eq!(record.section, Section::Read, "{}", record.name);
        for page_flag in ["limit", "offset"] {
            assert!(
                record.documented.iter().any(|flag| flag.long == page_flag),
                "{} takes --{page_flag}",
                record.name
            );
        }
    }
}
