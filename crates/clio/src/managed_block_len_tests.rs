// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the planned size of a managed block: `applied_len`
//! equals the bytes `apply` writes, and planning writes nothing.
//!
//! ## Owns
//! - Every assertion over `applied_len`
//!
//! ## Does not own
//! - The temp directory and fixture helpers (`managed_block_tests`)
//!
//! ## Boundary
//!
//! Test-only. Every file is built in a fresh temp directory, and every
//! assertion compares bytes.

use super::tests::{ID, TempDir, write_fixture};
use super::*;
use std::fs;

#[test]
fn applied_len_matches_the_bytes_apply_writes_and_writes_nothing() {
    let dir = TempDir::new("applied-len");
    let cases = [
        ("missing.md", None),
        ("empty.md", Some("")),
        ("text.md", Some("# notes\n")),
        ("no-eol.md", Some("# notes")),
        ("crlf.md", Some("# notes\r\n")),
        (
            "old-block.md",
            Some("before\n\n<!-- clio:begin clio-test -->\nold\n<!-- clio:end clio-test -->\n"),
        ),
    ];
    for (name, original) in cases {
        let file = dir.file(name);
        if let Some(text) = original {
            write_fixture(&file, text);
        }
        let planned = applied_len(&file, ID, "rule").expect("the size can be planned");
        assert_eq!(
            fs::read(&file).ok(),
            original.map(|text| text.as_bytes().to_vec()),
            "{name}: nothing written"
        );
        apply(&file, ID, "rule").expect("apply works");
        let written = fs::metadata(&file).expect("the file exists").len();
        assert_eq!(planned, written, "{name}");
        assert_eq!(
            applied_len(&file, ID, "rule").expect("unchanged plan"),
            written,
            "{name}: unchanged"
        );
    }
}
