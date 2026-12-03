// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing an item update that lands while the
//! item's index job is being processed.
//!
//! ## Owns
//! - The scenario tests for an update during a drain pass, a failing pass, and
//!   a rebuild, with and without a second pass that indexes the update first
//!
//! ## Does not own
//! - Production drain and rebuild behavior (`worker`, `rebuild`)
//! - The queue row's version rules (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on updates that overlap index work.

use crate::embed::Embedder;
use crate::embed_test_support::{
    FailEmbedder, FakeEmbedder, coordinator, fake_vector, leaf, store,
};
use crate::report::RebuildTargets;
use crate::worker::IndexCoordinator;
use clio_store::{EMBEDDING_DIMS, IndexJob, IndexStore, SqliteStore, Store};
use clio_types::AmError;
use std::sync::{Arc, Mutex};

const BANK: &str = "update-race";
const ID: &str = "itm-race";
const OLD: &str = "lantern quartz";
const NEW: &str = "zebra marmalade";

type Action = Box<dyn FnOnce(&Arc<SqliteStore>) + Send>;

/// Runs `action` inside the first embedding call, which is after the pass read
/// the old text and before the pass writes the vector and finishes the job.
struct FirstCall {
    store: Arc<SqliteStore>,
    action: Mutex<Option<Action>>,
    then: Arc<dyn Embedder>,
}

impl Embedder for FirstCall {
    fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
        let action = self.action.lock().unwrap().take();
        if let Some(action) = action {
            action(&self.store);
        }
        self.then.embed_batch(texts)
    }

    fn health(&self) -> Result<(), AmError> {
        self.then.health()
    }

    fn model_id(&self) -> String {
        self.then.model_id()
    }

    fn dims(&self) -> usize {
        self.then.dims()
    }
}

fn update(store: &Arc<SqliteStore>) {
    let updated = leaf(ID, BANK, NEW);
    store.update_memory_item(&updated, "actor").unwrap();
}

/// One complete pass by another worker on the same store.
fn other_pass(store: &Arc<SqliteStore>) {
    let other = coordinator(store, Arc::new(FakeEmbedder::new()));
    assert_eq!(other.process_pending(10).unwrap().applied, 1);
}

fn update_and_other_pass(store: &Arc<SqliteStore>) {
    update(store);
    other_pass(store);
}

/// A store with one queued item, and a coordinator whose first embedding call
/// runs `action`.
fn racing(
    then: Arc<dyn Embedder>,
    action: fn(&Arc<SqliteStore>),
) -> (Arc<SqliteStore>, IndexCoordinator) {
    let store = store();
    store
        .create_memory_item(&leaf(ID, BANK, OLD), "actor")
        .unwrap();
    let embedder = FirstCall {
        store: Arc::clone(&store),
        action: Mutex::new(Some(Box::new(action))),
        then,
    };
    let coordinator = coordinator(&store, Arc::new(embedder));
    (store, coordinator)
}

fn queued(store: &SqliteStore) -> Vec<IndexJob> {
    store.pending_index_jobs(10, None, u32::MAX).unwrap()
}

/// The queue holds one job; after it runs, both arms hold only the new text.
fn assert_repaired(store: &SqliteStore, coordinator: &IndexCoordinator) {
    assert_eq!(queued(store).len(), 1, "the item is queued again");
    assert_eq!(coordinator.process_pending(10).unwrap().applied, 1);
    assert_eq!(queued(store), Vec::new());
    assert!(found(store, "marmalade") && !found(store, "lantern"));
    let distance = |text| {
        let hits = store.knn(BANK, &fake_vector(text, EMBEDDING_DIMS), 5);
        hits.unwrap()[0].distance
    };
    assert!(distance(NEW) < 0.001, "new text: {}", distance(NEW));
    assert!(distance(OLD) > 0.001, "old text: {}", distance(OLD));
}

fn found(store: &SqliteStore, word: &str) -> bool {
    !store.lexical_search(BANK, word, &[], 5).unwrap().is_empty()
}

#[test]
fn an_update_during_a_pass_is_indexed_by_the_next_pass() {
    let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), update);
    coordinator.process_pending(10).unwrap();
    assert!(!found(&store, "marmalade"), "the pass read the old text");

    let next = coordinator.process_pending(10).unwrap();
    assert_eq!(next.applied, 1, "the update stays queued: {next:?}");
    assert!(found(&store, "marmalade"));
    assert!(!found(&store, "lantern"));
    assert_eq!(queued(&store), Vec::new());
}

#[test]
fn a_failed_pass_does_not_charge_the_newer_content() {
    let (store, coordinator) = racing(Arc::new(FailEmbedder), update);
    let report = coordinator.process_pending(10).unwrap();
    assert_eq!(report.failed, 0, "the failed text is replaced: {report:?}");

    let jobs = queued(&store);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!((jobs[0].attempts, &jobs[0].last_error), (0, &None));
    // The new text has not been tried, so it is due at once.
    assert_eq!(coordinator.process_pending(10).unwrap().failed, 1);
}

#[test]
fn an_update_during_a_rebuild_stays_queued() {
    let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), update);
    coordinator
        .rebuild_indexes(Some(BANK), RebuildTargets::Dense, false, true)
        .unwrap();
    let next = coordinator.process_pending(10).unwrap();
    assert_eq!(next.applied, 1, "the update stays queued: {next:?}");
    assert!(found(&store, "marmalade"));
}

#[test]
fn a_slow_pass_repairs_the_entry_it_wrote_over_newer_text() {
    let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), update_and_other_pass);
    coordinator.process_pending(10).unwrap();
    assert_repaired(&store, &coordinator);
}

/// A failed pass may have written its old word entry, so it is checked too.
#[test]
fn a_slow_failed_pass_queues_the_newer_text_again() {
    let (store, coordinator) = racing(Arc::new(FailEmbedder), update_and_other_pass);
    assert_eq!(coordinator.process_pending(10).unwrap().failed, 0);
    let jobs = queued(&store);
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].attempts, 0);
}

#[test]
fn a_rebuild_beside_a_pass_repairs_the_entry_it_wrote_over_newer_text() {
    for already_indexed in [false, true] {
        let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), update_and_other_pass);
        if already_indexed {
            // The rebuild then finds no queue row to take a version from.
            other_pass(&store);
        }
        coordinator
            .rebuild_indexes(Some(BANK), RebuildTargets::All, false, true)
            .unwrap();
        assert_repaired(&store, &coordinator);
    }
}

/// Two passes over one text must not queue work for each other.
#[test]
fn two_passes_over_the_same_text_leave_an_empty_queue() {
    let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), other_pass);
    coordinator.process_pending(10).unwrap();
    assert_eq!(queued(&store), Vec::new());

    let (store, coordinator) = racing(Arc::new(FakeEmbedder::new()), other_pass);
    coordinator
        .rebuild_indexes(Some(BANK), RebuildTargets::All, false, true)
        .unwrap();
    assert_eq!(queued(&store), Vec::new());
}
