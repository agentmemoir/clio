// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a MemTree row whose write failed
//! is stored by a later pass of the same process.
//!
//! ## Owns
//! - A commit that fails while the count of the bank stays the same
//!
//! ## Does not own
//! - What one process stores (`memtree_hook_tests`)
//! - Changes another process stores (`memtree_hook_restart_tests`)
//!
//! ## Boundary
//!
//! A new way for a row write to fail should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::maintenance::{LeafIndex, MaintenanceHook, MaintenanceSignal};
use crate::memtree::MemForest;
use crate::memtree_maint::MemTreeMaint;
use clio_store::{
    CiphertextEnvelope, DekProvider, LocalDevKms, MemTreeQuery, SqliteStore, Store, Zeroizing,
};
use clio_types::{AmError, EpisodicType, EpistemicKind, ErrorCode, ItemKind, MemoryItem};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const STAMP: &str = "2026-06-01T00:00:00Z";
const BANK: &str = "bank-fault";

/// A key store that refuses to seal one tree gist while armed, so one commit of
/// rows fails.
#[derive(Debug, Default)]
struct FailingSeal {
    inner: LocalDevKms,
    armed: AtomicBool,
}

impl DekProvider for FailingSeal {
    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }
    fn blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.ensure_blind_index_key()
    }
    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
        self.inner.bank_slot_tag()
    }
    fn ensure_bank_slot_tag(&self) -> Result<String, AmError> {
        self.inner.ensure_bank_slot_tag()
    }
    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        if field == "memtree.summary_gist" && self.armed.swap(false, Ordering::Relaxed) {
            return Err(AmError::new(ErrorCode::Internal, "key store is locked"));
        }
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        self.inner.decrypt(field, row_id, envelope)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

#[test]
fn a_later_wave_stores_the_leaf_of_a_failed_commit() {
    let kms = Arc::new(FailingSeal::default());
    let store = Arc::new(SqliteStore::open_in_memory(Arc::clone(&kms) as _).expect("store"));
    let leaves = Arc::new(LeafIndex::new());
    let maint = MemTreeMaint::with_store(
        Arc::new(Mutex::new(MemForest::new())),
        Arc::clone(&leaves),
        Arc::clone(&store) as Arc<dyn Store>,
    );
    let write = |id: &str| {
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
        store.create_memory_item(&item, "agent").expect("item");
        leaves.publish(item);
        maint.on_leaf_attached(MaintenanceSignal::leaf_attached(id, BANK));
    };
    let stored_items = || {
        let query = MemTreeQuery {
            bank_id: BANK.into(),
            ..MemTreeQuery::default()
        };
        let rows = store.query_memtree_nodes(&query).expect("rows");
        let mut items: Vec<String> = rows.into_iter().filter_map(|row| row.item_id).collect();
        items.sort_unstable();
        items
    };

    write("a");
    kms.armed.store(true, Ordering::Relaxed);
    write("b");
    assert_eq!(maint.persist_failures().0, 1);
    assert_eq!(stored_items(), ["a"]);

    maint.refresh_bank(BANK);
    assert_eq!(stored_items(), ["a", "b"]);
    assert_eq!(maint.persist_failures().0, 1);
}
