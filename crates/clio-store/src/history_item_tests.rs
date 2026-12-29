// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the chain walk over hand-made pointers.
//!
//! ## Owns
//! - Branching, cycle, dangling-pointer and unrelated-row assertions
//!
//! ## Does not own
//! - The backend reads (`sqlite_history_item_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{ItemEnd, ItemLink, VersionRow, chain_ids, versions};
use crate::erase_test_support::local_kms;

fn link(id: &str, corrects: Option<&str>, superseded_by: Option<&str>) -> ItemLink {
    ItemLink {
        id: id.into(),
        corrects: corrects.map(str::to_owned),
        superseded_by: superseded_by.map(str::to_owned),
    }
}

#[test]
fn every_member_of_a_chain_answers_the_whole_chain() {
    // a was corrected by b; c and b were both replaced by d; x and y are apart.
    let links = [
        link("a", None, Some("b")),
        link("b", Some("a"), Some("d")),
        link("c", None, Some("d")),
        link("x", None, Some("y")),
    ];
    for named in ["a", "b", "c", "d"] {
        let ids: Vec<String> = chain_ids(named, &links).into_iter().collect();
        assert_eq!(ids, ["a", "b", "c", "d"], "{named}");
    }
    assert_eq!(chain_ids("lone", &links).len(), 1);
}

#[test]
fn a_cycle_of_pointers_ends() {
    let links = [
        link("a", Some("b"), Some("b")),
        link("b", Some("a"), Some("a")),
    ];
    assert_eq!(chain_ids("a", &links).len(), 2);
}

#[test]
fn a_row_without_content_reports_no_text() {
    let row = VersionRow {
        id: "a".into(),
        valid_from: "2026-01-01T00:00:00Z".into(),
        valid_until: None,
        tx_from: "2026-01-01T00:00:00Z".into(),
        tx_until: None,
        discarded: false,
        content: None,
    };
    let read = versions(local_kms().as_ref(), vec![row], &[]).expect("versions");
    assert_eq!(read[0].text, None);
    assert_eq!(read[0].ended, ItemEnd::Current);
}
