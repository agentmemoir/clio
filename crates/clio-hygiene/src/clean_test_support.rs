// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module holds the fixtures shared by the clean test modules: the store,
//! the item, the target, and the two operation contexts.
//!
//! ## Owns
//! - `store`, a fresh in-memory SQLite store per call
//! - `faulty_store`, one whose reads of one subject fail with a chosen code
//! - `item`, `target`, and `args`, the shapes one clean call needs
//! - `ctx` / `bound_ctx`, an unbound and a credential-bound operation context
//!
//! ## Does not own
//! - Any test
//! - The clean orchestration itself (`clean.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::clean::{CleanAction, CleanArgs, CleanTarget};
use clio_store::{CiphertextEnvelope, DekProvider, LocalDevKms, SqliteStore, Zeroizing};
use clio_types::{
    Actor, AmError, Bank, EpistemicKind, ErrorCode, ItemKind, MemoryItem, OpContext,
    PrincipalLabel, SemanticCategory,
};
use std::sync::Arc;

/// A fresh in-memory store, so no test depends on another.
pub(crate) fn store() -> Arc<SqliteStore> {
    SqliteStore::open_in_memory(Arc::new(LocalDevKms::new()))
        .map(Arc::new)
        .expect("open sqlite")
}

/// Rows of the subject of item `id` seal normally but fail to open with `code`.
pub(crate) fn faulty_store(id: &str, code: ErrorCode) -> Arc<SqliteStore> {
    SqliteStore::open_in_memory(Arc::new(FaultyKms {
        inner: LocalDevKms::new(),
        subject_id: format!("subj-{id}"),
        code,
    }))
    .map(Arc::new)
    .expect("open sqlite")
}

struct FaultyKms {
    inner: LocalDevKms,
    subject_id: String,
    code: ErrorCode,
}

impl DekProvider for FaultyKms {
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }
    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        // A bank's key slot name ends with the subject id.
        if envelope.subject_id.ends_with(&self.subject_id) {
            return Err(AmError::new(self.code, "fixture fault"));
        }
        self.inner.decrypt(field, row_id, envelope)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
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
}

/// One memory item for a bank.
pub(crate) fn item(id: &str, bank: &str, gist: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: bank.into(),
        subject_id: format!("subj-{id}"),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::ToolConfig),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: Some(0.8),
        admission_score: Some(0.5),
        source_ref: Some("turn_9".into()),
        snapshot: None,
        gist: Some(gist.into()),
        valid_from: "2026-06-01T00:00:00Z".into(),
        valid_until: None,
        tx_from: "2026-06-01T00:00:00Z".into(),
        tx_until: None,
        created_at: "2026-06-01T00:00:00Z".into(),
        updated_at: "2026-06-01T00:00:00Z".into(),
        context: None,
    }
}

/// An operation with no presenting credential (the local-transport case).
pub(crate) fn ctx(bank: &str) -> OpContext {
    OpContext::new(Bank::new(bank), Actor::Agent)
}

/// The same operation presented by a named credential.
pub(crate) fn bound_ctx(bank: &str, label: &str) -> OpContext {
    OpContext::with_principal(Bank::new(bank), Actor::Agent, PrincipalLabel::new(label))
}

/// One clean target.
pub(crate) fn target(id: &str) -> CleanTarget {
    CleanTarget {
        item_id: id.into(),
        noise_score: Some(0.75),
        suggested_action: Some("archive".into()),
    }
}

/// One clean call's arguments.
pub(crate) fn args<'a>(
    store: &'a SqliteStore,
    opctx: &'a OpContext,
    targets: &'a [CleanTarget],
    action: CleanAction,
    confirm: bool,
) -> CleanArgs<'a> {
    CleanArgs {
        store,
        hygiene: store,
        ctx: opctx,
        targets,
        action,
        confirm,
        reason: "hygiene noise cleanup",
        timestamp: "2026-09-20T00:00:00Z",
        batch_id: "batch-1",
        note: Some("review me"),
    }
}
