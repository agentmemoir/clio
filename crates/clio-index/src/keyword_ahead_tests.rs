// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the keyword documents written while a
//! provider call is open.
//!
//! ## Owns
//! - The scenarios for a note stored or changed during an open call
//!
//! ## Does not own
//! - Production keyword passes (`keyword_ahead`)
//! - Job outcomes and retries (see `worker_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on keyword indexing during a provider call.

use crate::embed::Embedder;
use crate::embed_test_support::{FakeEmbedder, coordinator, leaf, store};
use clio_store::{IndexStore, SqliteStore, Store};
use clio_types::AmError;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const BANK: &str = "keyword-ahead";

/// A provider that answers only after the test drops the sender of `released`.
struct Held {
    called: mpsc::Sender<()>,
    released: Mutex<mpsc::Receiver<()>>,
    then: FakeEmbedder,
}

impl Embedder for Held {
    fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
        let _ = self.called.send(());
        let _ = self.released.lock().expect("released").recv();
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

/// Queue one note, hold the pass inside its provider call, run `write`, and
/// report whether `word` finds `id` by keyword within two seconds.
fn found_during_an_open_call(write: impl FnOnce(&Arc<SqliteStore>), word: &str, id: &str) -> bool {
    let store = store();
    let (called, in_flight) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let held = Held {
        called,
        released: Mutex::new(released),
        then: FakeEmbedder::new(),
    };
    let coordinator = coordinator(&store, Arc::new(held));
    store
        .create_memory_item(&leaf("itm-first", BANK, "harbour crane"), "actor")
        .unwrap();
    std::thread::scope(|scope| {
        let pass = scope.spawn(|| coordinator.process_pending(10).unwrap());
        in_flight
            .recv_timeout(Duration::from_secs(10))
            .expect("the pass reached the provider");
        write(&store);
        let deadline = Instant::now() + Duration::from_secs(2);
        let found = loop {
            let hits = IndexStore::lexical_search(&*store, BANK, word, &[], 5).unwrap();
            if hits.iter().any(|hit| hit.item_id == id) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(release);
        assert_eq!(pass.join().expect("pass").failed, 0);
        found
    })
}

#[test]
fn a_note_stored_during_an_open_call_is_keyword_searchable() {
    let write = |store: &Arc<SqliteStore>| {
        store
            .create_memory_item(&leaf("itm-later", BANK, "walnut orchard"), "actor")
            .unwrap();
    };
    assert!(found_during_an_open_call(write, "walnut", "itm-later"));
}

#[test]
fn a_note_changed_during_an_open_call_is_searchable_by_its_new_words() {
    let write = |store: &Arc<SqliteStore>| {
        store
            .update_memory_item(&leaf("itm-first", BANK, "zebra marmalade"), "actor")
            .unwrap();
    };
    assert!(found_during_an_open_call(write, "zebra", "itm-first"));
}
