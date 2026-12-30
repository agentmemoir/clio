// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the store double of the `belief_observe`
//! create-race tests.
//!
//! ## Owns
//! - `StaleFindStore`, which hides beliefs from a set number of proposition
//!   lookups and otherwise delegates
//!
//! ## Does not own
//! - The scenarios that use it (see `observe_flow_tests`)
//!
//! ## Boundary
//!
//! Test-only. A new `BeliefStore` method needs its delegation here.
//!
//! Keep this module focused on the double.

use clio_store::{BeliefStore, SqliteStore};
use clio_types::{BeliefObject, ConfidenceEntry};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Delegates to a real store but hides existing beliefs from proposition lookups
/// for `hide` calls, simulating the stale read a concurrent create-race loser sees.
pub(crate) struct StaleFindStore {
    pub(crate) inner: SqliteStore,
    pub(crate) hide: AtomicUsize,
}

impl BeliefStore for StaleFindStore {
    fn create_belief(&self, belief: &BeliefObject, actor: &str) -> Result<(), clio_types::AmError> {
        self.inner.create_belief(belief, actor)
    }

    fn append_confidence(
        &self,
        bank_id: &str,
        belief_id: &str,
        entry: &ConfidenceEntry,
        actor: &str,
    ) -> Result<(), clio_types::AmError> {
        self.inner
            .append_confidence(bank_id, belief_id, entry, actor)
    }

    fn append_confidence_with_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        entry: &ConfidenceEntry,
        actor: &str,
        context: Option<&str>,
    ) -> Result<(), clio_types::AmError> {
        self.inner
            .append_confidence_with_context(bank_id, belief_id, entry, actor, context)
    }

    fn get_belief(
        &self,
        bank_id: &str,
        belief_id: &str,
    ) -> Result<Option<BeliefObject>, clio_types::AmError> {
        self.inner.get_belief(bank_id, belief_id)
    }

    fn restored_subject(
        &self,
        bank_id: &str,
        belief: &BeliefObject,
    ) -> Result<String, clio_types::AmError> {
        self.inner.restored_subject(bank_id, belief)
    }

    /// `hide` is a budget: it hides exactly that many lookups and then delegates,
    /// as the second lookup on the race-loser path needs.
    fn find_belief_by_proposition(
        &self,
        bank_id: &str,
        proposition_key: &str,
    ) -> Result<Option<BeliefObject>, clio_types::AmError> {
        let hid = self
            .hide
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |h| h.checked_sub(1))
            .is_ok();
        if hid {
            return Ok(None);
        }
        self.inner
            .find_belief_by_proposition(bank_id, proposition_key)
    }

    fn belief_history(
        &self,
        bank_id: &str,
        belief_id: &str,
        as_of: Option<&str>,
    ) -> Result<Vec<ConfidenceEntry>, clio_types::AmError> {
        self.inner.belief_history(bank_id, belief_id, as_of)
    }

    fn inspect_belief_ciphertext(
        &self,
        bank_id: &str,
        belief_id: &str,
    ) -> Result<Option<String>, clio_types::AmError> {
        self.inner.inspect_belief_ciphertext(bank_id, belief_id)
    }

    fn list_beliefs(&self, bank_id: &str) -> Result<Vec<BeliefObject>, clio_types::AmError> {
        self.inner.list_beliefs(bank_id)
    }

    fn unopened_belief_contexts(&self, bank_id: &str) -> Result<Vec<String>, clio_types::AmError> {
        self.inner.unopened_belief_contexts(bank_id)
    }
}
