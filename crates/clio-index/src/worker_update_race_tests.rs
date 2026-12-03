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
//!   a rebuild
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
use crate::embed_test_support::{FailEmbedder, FakeEmbedder, coordinator, leaf, store};
use crate::report::RebuildTargets;
use clio_store::{IndexStore, SqliteStore, Store};
use clio_types::AmError;
use std::sync::{Arc, Mutex};

const BANK: &str = "update-race";
const ID: &str = "itm-race";

/// Updates the item inside its first embedding call, which is after the pass
/// read the old text and before the pass finishes the job.
struct UpdatesItem {
    store: Mutex<Option<Arc<SqliteStore>>>,
    then: Arc<dyn Embedder>,
}

impl Embedder for UpdatesItem {
    fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
        if let Some(store) = self.store.lock().unwrap().take() {
            let updated = leaf(ID, BANK, "zebra marmalade");
            store.update_memory_item(&updated, "actor").unwrap();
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

/// A store with one queued item, and an embedder that updates it mid-pass.
fn racing(then: Arc<dyn Embedder>) -> (Arc<SqliteStore>, Arc<UpdatesItem>) {
    let store = store();
    let first = leaf(ID, BANK, "lantern quartz");
    store.create_memory_item(&first, "actor").unwrap();
    let embedder = UpdatesItem {
        store: Mutex::new(Some(Arc::clone(&store))),
        then,
    };
    (store, Arc::new(embedder))
}

fn found(store: &SqliteStore, word: &str) -> bool {
    !store.lexical_search(BANK, word, &[], 5).unwrap().is_empty()
}

#[test]
fn an_update_during_a_pass_is_indexed_by_the_next_pass() {
    let (store, embedder) = racing(Arc::new(FakeEmbedder::new()));
    let coordinator = coordinator(&store, embedder);
    coordinator.process_pending(10).unwrap();
    assert!(!found(&store, "marmalade"), "the pass read the old text");

    let next = coordinator.process_pending(10).unwrap();
    assert_eq!(next.applied, 1, "the update stays queued: {next:?}");
    assert!(found(&store, "marmalade"));
    assert!(!found(&store, "lantern"));
    let left = store.pending_index_jobs(10, None, u32::MAX).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_failed_pass_does_not_charge_the_newer_content() {
    let (store, embedder) = racing(Arc::new(FailEmbedder));
    let coordinator = coordinator(&store, embedder);
    let report = coordinator.process_pending(10).unwrap();
    assert_eq!(report.failed, 0, "the failed text is replaced: {report:?}");

    let jobs = store.pending_index_jobs(10, None, u32::MAX).unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!((jobs[0].attempts, &jobs[0].last_error), (0, &None));
    // The new text has not been tried, so it is due at once.
    assert_eq!(coordinator.process_pending(10).unwrap().failed, 1);
}

#[test]
fn an_update_during_a_rebuild_stays_queued() {
    let (store, embedder) = racing(Arc::new(FakeEmbedder::new()));
    let coordinator = coordinator(&store, embedder);
    coordinator
        .rebuild_indexes(Some(BANK), RebuildTargets::Dense, false, true)
        .unwrap();
    let next = coordinator.process_pending(10).unwrap();
    assert_eq!(next.applied, 1, "the update stays queued: {next:?}");
    assert!(found(&store, "marmalade"));
}
