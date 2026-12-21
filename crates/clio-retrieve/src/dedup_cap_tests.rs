// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests the page-local duplicate cap: the floor that applies with no read cap,
//! text normalization and token overlap, the exact and near-duplicate counts,
//! and the prefer-consolidated suppression of raw sources.
//!
//! ## Owns
//! - `effective_cap`, `normalize_exact`, `token_set`, and `jaccard`
//! - `cap_near_duplicates` and `narrow_page` on a hand-built page
//!
//! ## Does not own
//! - The end-to-end recall outcome (see `dedup_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{
    EXACT_DUPLICATE_CAP, NarrowPass, cap_near_duplicates, effective_cap, jaccard, narrow_page,
    normalize_exact, token_set,
};
use crate::fixtures_tests::semantic_item;
use crate::fusion::ArmSignal;
use crate::{DedupConfig, FusedHit, HUB_DISTILL_SOURCE_REF};
use clio_config::retention::{DuplicateTolerance, RecallScope};
use clio_types::MemoryItem;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn hit(id: &str, score: f64) -> FusedHit {
    FusedHit {
        id: id.into(),
        score,
        arms: vec![ArmSignal::default(); 2],
        rerank_score: None,
        age_factor: 1.0,
        trust_factor: 1.0,
    }
}

fn raw(id: &str, gist: &str) -> MemoryItem {
    semantic_item(id, "bank", gist)
}

/// A hub-distilled consolidated parent claiming `neighbors`.
fn parent(id: &str, hub: &str, neighbors: &[&str], gist: &str) -> MemoryItem {
    let mut item = semantic_item(id, "bank", gist);
    item.source_ref = Some(HUB_DISTILL_SOURCE_REF.into());
    item.snapshot = Some(json!({
        "hub_id": hub,
        "neighbor_ids": neighbors,
        "neighbor_count": neighbors.len(),
    }));
    item
}

fn map(items: Vec<MemoryItem>) -> BTreeMap<String, MemoryItem> {
    items.into_iter().map(|i| (i.id.clone(), i)).collect()
}

fn cfg(scope: RecallScope, prefer: bool, tolerance: DuplicateTolerance) -> DedupConfig {
    DedupConfig {
        scope,
        prefer_consolidated: prefer,
        tolerance,
    }
}

fn pass(prefer: bool, cap: f64) -> NarrowPass {
    NarrowPass {
        prefer_consolidated: prefer,
        cap,
        limit: 10,
        budget: None,
    }
}

fn ids(hits: &[FusedHit]) -> Vec<&str> {
    hits.iter().map(|h| h.id.as_str()).collect()
}

fn assert_close(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
}

#[test]
fn the_exact_floor_applies_when_no_read_cap_is_active() {
    let balanced = cfg(RecallScope::Full, false, DuplicateTolerance::Balanced);
    assert_close(effective_cap(balanced), EXACT_DUPLICATE_CAP);

    let strict = cfg(RecallScope::Full, false, DuplicateTolerance::Strict);
    assert_close(
        effective_cap(strict),
        DuplicateTolerance::Strict.read_similarity_cap(),
    );
}

#[test]
fn normalization_ignores_case_punctuation_and_spacing_but_not_word_order() {
    assert_eq!(normalize_exact("Dark  Mode!"), normalize_exact("dark mode"));
    assert_eq!(normalize_exact("  --Dark, MODE.  "), "dark mode");
    assert_eq!(normalize_exact("...!!!"), "");
    assert_ne!(
        normalize_exact("Page 1 Item 2"),
        normalize_exact("Page 2 Item 1")
    );
}

#[test]
fn token_sets_and_jaccard_measure_word_overlap() {
    let a = token_set("alpha beta");
    let b = token_set("beta gamma");
    assert_close(jaccard(&a, &b), 1.0 / 3.0);
    assert_close(jaccard(&a, &a), 1.0);
    assert_close(jaccard(&BTreeSet::new(), &BTreeSet::new()), 0.0);
    assert_eq!(
        token_set("Hello, world! hello"),
        BTreeSet::from(["hello".to_owned(), "world".to_owned()])
    );
}

#[test]
fn a_cap_below_one_drops_identical_and_near_duplicates_and_counts_them_apart() {
    let items = map(vec![
        raw("A", "User prefers dark mode"),
        raw("B", "User prefers dark mode"),
        raw("C", "User prefers dark mode today"),
        raw("D", "Unrelated topic entirely"),
    ]);
    let candidates = vec![hit("A", 0.9), hit("B", 0.8), hit("C", 0.7), hit("D", 0.6)];

    // C shares 4 of 5 tokens with A: 0.8, which is at or above the 0.5 cap.
    let outcome = cap_near_duplicates(candidates, &items, 0.5);
    assert_eq!(
        outcome.kept_ids,
        BTreeSet::from(["A".to_owned(), "D".to_owned()])
    );
    assert_eq!(outcome.exact_dropped, 1);
    assert_eq!(outcome.near_dropped, 1);
}

#[test]
fn the_exact_floor_keeps_near_duplicates_and_drops_only_identical_text() {
    let items = map(vec![
        raw("A", "User prefers dark mode"),
        raw("B", "User prefers dark mode today"),
        raw("C", "User prefers dark mode"),
    ]);
    let candidates = vec![hit("A", 0.9), hit("B", 0.8), hit("C", 0.7)];

    let outcome = cap_near_duplicates(candidates, &items, EXACT_DUPLICATE_CAP);
    assert_eq!(
        outcome.kept_ids,
        BTreeSet::from(["A".to_owned(), "B".to_owned()])
    );
    assert_eq!(outcome.exact_dropped, 1);
    assert_eq!(outcome.near_dropped, 0);
}

#[test]
fn an_item_without_text_or_missing_from_the_map_is_never_a_duplicate() {
    let items = map(vec![raw("A", "")]);
    let candidates = vec![hit("A", 0.9), hit("GONE", 0.8)];

    let outcome = cap_near_duplicates(candidates, &items, 0.5);
    assert_eq!(
        outcome.kept_ids,
        BTreeSet::from(["A".to_owned(), "GONE".to_owned()])
    );
    assert_eq!(outcome.exact_dropped, 0);
    assert_eq!(outcome.near_dropped, 0);
}

#[test]
fn narrow_page_reports_false_when_nothing_is_dropped() {
    let items = map(vec![raw("A", "alpha fact"), raw("B", "beta fact")]);
    let mut filtered = vec![hit("A", 0.9), hit("B", 0.8)];
    let mut suppressed = Vec::new();
    let mut near = 0;
    let mut exact = 0;

    let changed = narrow_page(
        &mut filtered,
        &items,
        &pass(false, EXACT_DUPLICATE_CAP),
        &mut suppressed,
        &mut near,
        &mut exact,
    );
    assert!(!changed);
    assert_eq!(ids(&filtered), vec!["A", "B"]);
    assert_eq!(suppressed, Vec::<String>::new());
    assert_eq!((near, exact), (0, 0));
}

#[test]
fn narrow_page_counts_the_near_duplicates_it_removes() {
    let items = map(vec![
        raw("A", "User prefers dark mode"),
        raw("C", "User prefers dark mode today"),
    ]);
    let mut filtered = vec![hit("A", 0.9), hit("C", 0.8)];
    let mut suppressed = Vec::new();
    let mut near = 0;
    let mut exact = 0;

    let changed = narrow_page(
        &mut filtered,
        &items,
        &pass(false, 0.5),
        &mut suppressed,
        &mut near,
        &mut exact,
    );
    assert!(changed);
    assert_eq!(ids(&filtered), vec!["A"]);
    assert_eq!((near, exact), (1, 0));
    assert_eq!(suppressed, Vec::<String>::new());
}

#[test]
fn a_current_parent_suppresses_its_raw_sources_on_the_page() {
    let items = map(vec![
        parent("P", "hub", &["A", "B"], "consolidated gist"),
        raw("A", "alpha fact"),
        raw("B", "beta fact"),
        raw("C", "gamma fact"),
    ]);
    let mut filtered = vec![hit("P", 0.9), hit("A", 0.8), hit("B", 0.7), hit("C", 0.6)];
    let mut suppressed = Vec::new();
    let mut near = 0;
    let mut exact = 0;

    let changed = narrow_page(
        &mut filtered,
        &items,
        &pass(true, EXACT_DUPLICATE_CAP),
        &mut suppressed,
        &mut near,
        &mut exact,
    );
    assert!(changed);
    suppressed.sort();
    assert_eq!(suppressed, vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(ids(&filtered), vec!["P", "C"]);
    assert_eq!((near, exact), (0, 0));
}

#[test]
fn the_default_scope_config_is_read_cap_inactive_with_balanced_tolerance() {
    let neutral = cfg(RecallScope::Full, false, DuplicateTolerance::Balanced);
    assert!(!neutral.read_cap_active());
}
