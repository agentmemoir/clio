// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the order of belief contexts.
//!
//! ## Owns
//! - The greatest context of a set, whatever the order of the merges
//! - The times that count as a correction, and their written form
//!
//! ## Does not own
//! - What a node receives and records (`clio-sync` belief context tests)
//!
//! ## Boundary
//!
//! These tests break when another context wins or a time is read differently;
//! they never change that rule.
//!
//! Keep this module focused on the order.

use super::{ContextMerge, RankedContext, context_corrected_at, context_stamp, merge_contexts};

const CREATED: &str = "2026-01-01T00:00:00Z";
const CREATED_MS: i64 = 1_767_225_600_000;

/// Every order of `left`, each appended to `done`.
fn orders<T: Copy>(done: &[T], left: &[T], out: &mut Vec<Vec<T>>) {
    if left.is_empty() {
        out.push(done.to_vec());
    }
    for (n, next) in left.iter().enumerate() {
        let done = [done, &[*next]].concat();
        let left = [&left[..n], &left[n + 1..]].concat();
        orders(&done, &left, out);
    }
}

#[test]
fn every_order_of_merges_keeps_the_greatest_context() {
    let ranked = |corrected, text| RankedContext { corrected, text };
    let contexts = [
        ranked(None, "first"),
        ranked(None, "zzz"),
        ranked(Some(1), "second"),
        ranked(Some(3), "again"),
        ranked(Some(3), "first"),
    ];
    let mut all = Vec::new();
    orders(&[], &contexts, &mut all);
    assert_eq!(all.len(), 120);
    for order in all {
        let mut held = None;
        for received in &order {
            if merge_contexts(held, *received).0 {
                held = Some(*received);
            }
            assert!(
                !merge_contexts(held, *received).0,
                "a second time: {order:?}"
            );
        }
        assert_eq!(held, Some(ranked(Some(3), "first")), "{order:?}");
    }
}

#[test]
fn a_merge_reports_a_text_that_lost_without_a_later_correction() {
    let held = |corrected, text| Some(RankedContext { corrected, text });
    let received = |corrected| RankedContext {
        corrected,
        text: "m",
    };
    for (held, at, want) in [
        (None, None, (true, ContextMerge::Agreed)),
        (held(None, "m"), None, (false, ContextMerge::Agreed)),
        (held(None, "m"), Some(2), (true, ContextMerge::Agreed)),
        (held(Some(3), "m"), Some(2), (false, ContextMerge::Agreed)),
        (held(Some(1), "z"), Some(2), (true, ContextMerge::Agreed)),
        (
            held(Some(3), "a"),
            Some(2),
            (false, ContextMerge::HeldStays),
        ),
        (
            held(Some(2), "z"),
            Some(2),
            (false, ContextMerge::HeldStays),
        ),
        (
            held(Some(2), "a"),
            Some(2),
            (true, ContextMerge::TieReplaced),
        ),
        (held(None, "a"), None, (true, ContextMerge::TieReplaced)),
    ] {
        assert_eq!(merge_contexts(held, received(at)), want, "{held:?} {at:?}");
    }
}

#[test]
fn only_a_readable_time_other_than_the_creation_time_is_a_correction() {
    for (as_of, want) in [
        (None, None),
        (Some(CREATED), None),
        (Some("zzzz"), None),
        (Some("2026-02-30T00:00:00Z"), None),
        // Before the first year a stamp can name, so it could not be read back.
        (Some("0000-01-01T00:00:00+05:00"), None),
        (Some("2026-01-01T00:00:00.000Z"), Some(CREATED_MS)),
        (
            Some("2026-01-01T02:00:01.900+02:00"),
            Some(CREATED_MS + 1_000),
        ),
    ] {
        assert_eq!(context_corrected_at(as_of, CREATED), want, "{as_of:?}");
    }
    assert_eq!(context_corrected_at(Some("zzzz"), "zzzz"), None);
}

#[test]
fn a_written_time_is_read_back() {
    for at in [None, Some(CREATED_MS), Some(CREATED_MS + 5_000)] {
        let written = context_stamp(at, CREATED);
        assert_eq!(
            context_corrected_at(Some(&written), CREATED),
            at,
            "{written}"
        );
    }
}
