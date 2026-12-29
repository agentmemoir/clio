// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the engine stores nothing of an item
//! an erasure cleared, also when the erasure ran in another process.
//!
//! ## Owns
//! - An attach, a refresh wave, and a late signal after an erasure the engine was not
//!   told of
//! - The nodes that stay are stored again with their summaries
//! - A forced wave of the process that holds the tree rebuilds the summaries that
//!   an open after an upgrade cleared, and a process that starts later does not
//!
//! ## Does not own
//! - Detaching a leaf the engine is told of (`memtree_maint_erase_tests`)
//! - What the store refuses and clears (`clio_store::MemTreeErasureStore`)
//!
//! ## Boundary
//!
//! A new path that stores a node should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::hub_distill_test_support::CrashSeam;
use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::MemForest;
use crate::memtree_maint::MemTreeMaint;
use clio_store::{
    ComplianceStore, LocalDevKms, MemTreeQuery, SqliteStore, Store, SubjectEraseSpec,
};
use clio_types::{EpisodicType, EpistemicKind, ItemKind, MemoryItem};
use std::sync::{Arc, Mutex};

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

const BANK: &str = "hook-erase-bank";
const STAMP: &str = "2026-06-01T00:00:00Z";

/// An engine over a store that another process can reach too.
struct Engine {
    store: Arc<SqliteStore>,
    seam: Arc<CrashSeam>,
    leaves: Arc<LeafIndex>,
    maint: Arc<MemTreeMaint>,
}

impl Engine {
    fn new() -> Self {
        Self::over(SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("store"))
    }

    fn over(store: SqliteStore) -> Self {
        let store = Arc::new(store);
        let seam = CrashSeam::new(Arc::clone(&store) as Arc<dyn Store>);
        let leaves = Arc::new(LeafIndex::new());
        let maint = MemTreeMaint::with_store(
            Arc::new(Mutex::new(MemForest::new())),
            Arc::clone(&leaves),
            Arc::clone(&seam) as Arc<dyn Store>,
        );
        Self {
            store,
            seam,
            leaves,
            maint,
        }
    }

    /// Store an item whose id is also its subject and its text.
    fn publish(&self, id: &str) {
        let item = MemoryItem {
            id: id.into(),
            bank_id: BANK.into(),
            subject_id: format!("subject-{id}"),
            kind: ItemKind::Episodic,
            category: None,
            episodic_type: Some(EpisodicType::Gist),
            epistemic_kind: EpistemicKind::Fact,
            source_type: None,
            confidence: None,
            admission_score: Some(0.7),
            source_ref: None,
            snapshot: None,
            gist: Some(format!("text of {id}")),
            valid_from: STAMP.into(),
            valid_until: None,
            tx_from: STAMP.into(),
            tx_until: None,
            created_at: STAMP.into(),
            updated_at: STAMP.into(),
            context: None,
        };
        self.store.create_memory_item(&item, "agent").expect("item");
        self.leaves.publish(item);
    }

    fn signal(&self, id: &str) {
        self.maint
            .on_leaf_attached(MaintenanceSignal::leaf_attached(id, BANK));
    }

    fn attach(&self, id: &str) {
        self.publish(id);
        self.signal(id);
    }

    /// Erase the subject of an item without telling the engine.
    fn erase(&self, id: &str) {
        erase(&self.store, id);
    }

    /// The stored texts, and the items the stored leaves name.
    fn stored(&self) -> (String, Vec<String>) {
        let rows = self
            .store
            .query_memtree_nodes(&MemTreeQuery {
                bank_id: BANK.into(),
                ..MemTreeQuery::default()
            })
            .expect("rows");
        let texts: Vec<&str> = rows
            .iter()
            .filter_map(|row| row.summary_gist.as_deref())
            .collect();
        let mut items: Vec<String> = rows.iter().filter_map(|row| row.item_id.clone()).collect();
        items.sort_unstable();
        (texts.join("\n"), items)
    }

    fn assert_stored(&self, items: &[&str], erased: &str) {
        let (texts, stored) = self.stored();
        assert!(!texts.contains(erased), "{erased} is stored: {texts}");
        assert_eq!(stored, items, "the stored leaves");
        assert_eq!(self.maint.persist_failures(), (0, None));
    }
}

fn erase(store: &SqliteStore, id: &str) {
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: &format!("subject-{id}"),
            request_id: &format!("request-{id}"),
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: STAMP,
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .expect("erase");
}

#[test]
fn an_attach_after_an_erasure_stores_nothing_of_the_erased_item() {
    let engine = Engine::new();
    engine.attach("alpha");
    engine.attach("beta");
    engine.maint.refresh_bank(BANK);
    assert!(engine.stored().0.contains("| text of beta"), "a summary");

    engine.erase("alpha");
    engine.attach("gamma");
    engine.assert_stored(&["beta", "gamma"], "alpha");

    engine.maint.refresh_bank(BANK);
    engine.assert_stored(&["beta", "gamma"], "alpha");
    let texts = engine.stored().0;
    assert!(texts.contains("text of beta | text of gamma"), "{texts}");
}

#[test]
fn a_refresh_after_an_erasure_stores_nothing_of_the_erased_item() {
    let engine = Engine::new();
    engine.attach("alpha");
    engine.attach("beta");
    engine.erase("alpha");
    engine.maint.refresh_bank(BANK);
    engine.assert_stored(&["beta"], "alpha");
}

/// The engine has already seen the erasure when the signal of the erased item
/// arrives, so the count of the bank alone does not tell.
#[test]
fn a_signal_that_arrives_after_an_erasure_stores_nothing() {
    let engine = Engine::new();
    engine.publish("alpha");
    engine.attach("beta");
    engine.erase("alpha");
    engine.attach("gamma");
    engine.signal("alpha");
    engine.assert_stored(&["beta", "gamma"], "alpha");
    engine.maint.refresh_bank(BANK);
    engine.assert_stored(&["beta", "gamma"], "alpha");
}

/// The rows were already checked when the erasure ran.
#[test]
fn an_erasure_between_the_check_and_the_write_is_not_missed() {
    let engine = Engine::new();
    engine.attach("alpha");
    engine.attach("beta");
    engine.maint.refresh_bank(BANK);
    let store = Arc::clone(&engine.store);
    engine
        .seam
        .after_next_erasure_read(move || erase(&store, "alpha"));
    engine.attach("gamma");
    engine.assert_stored(&["beta", "gamma"], "alpha");
    engine.maint.refresh_bank(BANK);
    engine.assert_stored(&["beta", "gamma"], "alpha");
}

/// An erasure clears every stored summary of its bank, because the rows do not
/// tell which items a summary was built from. The next write stores the ones
/// that hold nothing of the erased item again.
#[test]
fn the_summaries_an_erasure_did_not_concern_are_stored_again() {
    let engine = Engine::new();
    let ids: Vec<String> = (0..12).map(|n| format!("kept-{n:02}")).collect();
    for id in &ids {
        engine.attach(id);
    }
    engine.attach("omega");
    engine.maint.refresh_bank(BANK);
    engine.maint.refresh_bank(BANK);

    engine.erase("omega");
    engine.attach("sigma");
    engine.maint.refresh_bank(BANK);

    let (texts, _) = engine.stored();
    assert!(!texts.contains("omega"), "{texts}");
    let summaries = texts.lines().filter(|text| text.starts_with("aggregate"));
    let named: String = summaries.collect();
    assert!(ids.iter().all(|id| named.contains(id)), "{texts}");
}

/// Another process opens the database for the first time after an upgrade, which
/// clears its stored summaries. A process that starts then has an empty tree and
/// builds none. The next forced wave of the process that holds the tree does.
#[test]
fn a_forced_wave_rebuilds_the_summaries_an_open_after_an_upgrade_cleared() {
    let stamp = std::time::UNIX_EPOCH.elapsed().expect("clock").as_nanos();
    let name = format!("clio-write-upgrade-{}-{stamp}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    let kms = Arc::new(LocalDevKms::new());
    let open = || SqliteStore::open(&dir.join("clio.db"), kms.clone()).expect("store");
    let engine = Engine::over(open());
    engine.attach("alpha");
    engine.attach("beta");
    engine.maint.refresh_bank(BANK);
    let built = engine.stored();
    assert!(
        built.0.contains("text of alpha | text of beta"),
        "{built:?}"
    );

    engine
        .store
        .test_execute(
            "DELETE FROM schema_settings WHERE key = 'earlier_memtree_summaries_cleared_2'",
        )
        .expect("the shape an earlier release left");
    drop(open());
    let cleared = engine.stored().0;
    assert!(!cleared.contains(" | "), "{cleared}");
    let later = Engine::over(open());
    later.maint.refresh_bank(BANK);
    drop(later);
    assert_eq!(engine.stored().0, cleared, "an empty tree builds nothing");

    let nodes = {
        let mut forest = engine.maint.forest.lock().expect("forest");
        forest.tree_mut(BANK).force_dirty_all_internal()
    };
    engine.maint.enqueue_dirty(BANK, &nodes);
    engine.maint.refresh_bank(BANK);
    assert_eq!(engine.stored(), built);
    assert_eq!(engine.maint.persist_failures(), (0, None));
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}
