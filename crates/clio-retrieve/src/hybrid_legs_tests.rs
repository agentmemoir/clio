// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for point-in-time recall over closed rows: what
//! every candidate arm may hand the shared fetch when the request has `as_of`.
//!
//! ## Owns
//! - Recall after an invalidation and after a correction, on both time axes,
//!   on SQLite and on Postgres
//!
//! ## Does not own
//! - The interval rule itself (`filter_tests`) or the backend search SQL
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::fixtures_tests as fx;
use crate::hybrid::HybridRetriever;
use crate::types::{RetrieveOutcome, RetrieveRequest};
use clio_store::{CorrectionSpec, IndexStore, ScopedSchema, Store, VectorSlot, lock_pg_test};
use clio_types::{MemoryItem, TimeAxis};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const BEFORE_CLOSE: &str = "2026-03-15T12:00:00Z";
const CLOSED_AT: &str = "2026-06-01T00:00:00Z";
const AFTER_CLOSE: &str = "2026-07-01T00:00:00Z";

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Distinct inside one process; each Postgres run has a schema of its own.
fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", SEQUENCE.fetch_add(1, Ordering::Relaxed))
}

/// Store one item with both of its index rows. The text holds every word of
/// the recall query: Postgres matches only documents that have them all.
fn index<S: Store + IndexStore>(store: &S, entry: &MemoryItem) {
    store
        .put_lexical_doc(&entry.bank_id, &entry.id, "zebra crossing yesterday")
        .expect("lexical");
    store
        .upsert_vector(&VectorSlot {
            item_id: entry.id.clone(),
            bank_id: entry.bank_id.clone(),
            model_id: clio_store::DEFAULT_EMBEDDING_MODEL.into(),
            embedding: fx::vector(1),
        })
        .expect("vector");
}

fn seed<S: Store + IndexStore>(store: &S, bank: &str) -> MemoryItem {
    let mut entry = fx::item(&unique("prior"), bank, "zebra crossing");
    entry.valid_until = Some("2026-12-01T00:00:00Z".into());
    store.create_memory_item(&entry, "agent").expect("create");
    index(store, &entry);
    entry
}

fn recall<S: Store + IndexStore + 'static>(
    store: &Arc<S>,
    bank: &str,
    as_of: Option<(TimeAxis, &str)>,
) -> RetrieveOutcome {
    let mut retriever = HybridRetriever::new(
        Arc::clone(store) as Arc<dyn Store>,
        Arc::clone(store) as Arc<dyn IndexStore>,
    );
    retriever.set_embedder(Arc::new(fx::FixedEmbedder {
        vector: fx::vector(1),
    }));
    // "yesterday" wakes the temporal arm, whose window is the day before the anchor.
    let mut req = RetrieveRequest::new(bank, "zebra yesterday");
    req.now = Some(AFTER_CLOSE.into());
    req.query_anchor = Some("2026-03-16T00:00:00Z".into());
    if let Some((axis, at)) = as_of {
        req.time_axis = axis;
        req.as_of = Some(at.into());
    }
    retriever.retrieve(&req).expect("retrieve")
}

/// The page is exactly `ids`, and each arm itself returned that many candidates.
fn assert_recalls(out: &RetrieveOutcome, ids: &[&str]) {
    assert_eq!(fx_ids(out), ids, "{:?}", out.warnings);
    assert_eq!(out.dense_candidates, ids.len(), "dense arm");
    assert_eq!(out.lexical_candidates, ids.len(), "lexical arm");
}

fn fx_ids(out: &RetrieveOutcome) -> Vec<&str> {
    out.hits.iter().map(|h| h.hit.item_id.as_str()).collect()
}

fn invalidated_item_is_recalled_only_as_of_its_validity<S>(store: &Arc<S>)
where
    S: Store + IndexStore + 'static,
{
    let bank = unique("asof-invalidate");
    let id = seed(store.as_ref(), &bank).id;
    store
        .invalidate_item(&bank, &id, CLOSED_AT, CLOSED_AT, None, "agent")
        .expect("invalidate");

    for axis in [TimeAxis::Valid, TimeAxis::Transaction] {
        let out = recall(store, &bank, Some((axis, BEFORE_CLOSE)));
        assert_recalls(&out, &[&id]);
        assert_recalls(&recall(store, &bank, Some((axis, AFTER_CLOSE))), &[]);
    }
    // The temporal arm runs on the same rule.
    let out = recall(store, &bank, Some((TimeAxis::Valid, BEFORE_CLOSE)));
    assert_eq!(out.temporal_candidates, Some(1), "temporal arm");

    let current = recall(store, &bank, None);
    assert_recalls(&current, &[]);
    assert_eq!(current.temporal_candidates, Some(0), "temporal arm");
}

fn corrected_item_is_recalled_as_of_before_the_correction<S>(store: &Arc<S>)
where
    S: Store + IndexStore + 'static,
{
    let bank = unique("asof-correct");
    let prior = seed(store.as_ref(), &bank);
    let mut next = prior.clone();
    next.id = unique("next");
    next.valid_from = CLOSED_AT.into();
    next.valid_until = None;
    next.tx_from = CLOSED_AT.into();
    store
        .correct_item(&CorrectionSpec {
            bank_id: bank.clone(),
            prior_item_id: prior.id.clone(),
            new_item: next.clone(),
            reason: "wrong value".into(),
            actor: "agent".into(),
            timestamp: CLOSED_AT.into(),
        })
        .expect("correct");
    index(store.as_ref(), &next);

    for axis in [TimeAxis::Valid, TimeAxis::Transaction] {
        assert_recalls(
            &recall(store, &bank, Some((axis, BEFORE_CLOSE))),
            &[&prior.id],
        );
        assert_recalls(
            &recall(store, &bank, Some((axis, AFTER_CLOSE))),
            &[&next.id],
        );
    }
    assert_recalls(&recall(store, &bank, None), &[&next.id]);
}

/// Rows the instant hides take no place under a leg's limit.
fn hidden_rows_do_not_fill_the_limit<S: Store + IndexStore>(store: &S) {
    let bank = unique("asof-limit");
    // Ahead of the shown row in every arm, but not there yet at the instant.
    let mut later = fx::item(&unique("later"), &bank, "zebra");
    later.valid_from = CLOSED_AT.into();
    store.create_memory_item(&later, "agent").expect("create");
    store
        .put_lexical_doc(&bank, &later.id, "zebra zebra zebra")
        .expect("lexical");
    let shown = seed(store, &bank);
    for (id, vector) in [(&later.id, fx::vector(1)), (&shown.id, fx::vector(2))] {
        store
            .upsert_vector(&VectorSlot {
                item_id: id.clone(),
                bank_id: bank.clone(),
                model_id: clio_store::DEFAULT_EMBEDDING_MODEL.into(),
                embedding: vector,
            })
            .expect("vector");
    }

    let as_of = Some((TimeAxis::Valid, BEFORE_CLOSE));
    let lexical = store
        .lexical_search_as_of(&bank, "zebra", &[], 1, as_of)
        .expect("lexical");
    assert_eq!(lexical[0].item_id, shown.id, "lexical arm");
    let dense = store
        .dense_search_as_of(&bank, &fx::vector(1), &[], 1, as_of)
        .expect("dense");
    assert_eq!(dense[0].item_id, shown.id, "dense arm");
    let window = store
        .item_ids_in_window(
            &bank,
            TimeAxis::Valid,
            "2026-01-01T00:00:00Z",
            AFTER_CLOSE,
            1,
            Some(BEFORE_CLOSE),
        )
        .expect("window");
    assert_eq!(window, [shown.id], "temporal arm");
}

#[test]
fn sqlite_recall_as_of_limits_count_visible_rows_only() {
    hidden_rows_do_not_fill_the_limit(fx::store().as_ref());
}

#[test]
fn sqlite_recall_as_of_finds_an_invalidated_item() {
    invalidated_item_is_recalled_only_as_of_its_validity(&fx::store());
}

#[test]
fn sqlite_recall_as_of_finds_a_corrected_prior() {
    corrected_item_is_recalled_as_of_before_the_correction(&fx::store());
}

#[test]
fn postgres_recall_as_of_finds_closed_rows() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the retrieve as-of Postgres test") else {
        return;
    };
    let _guard = lock_pg_test();
    // A private schema: the vector index holds this test's rows and no others.
    let schema = ScopedSchema::new(&url);
    let store = Arc::new(schema.open());
    invalidated_item_is_recalled_only_as_of_its_validity(&store);
    corrected_item_is_recalled_as_of_before_the_correction(&store);
    hidden_rows_do_not_fill_the_limit(store.as_ref());
}
