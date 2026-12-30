// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module holds the `SyncStore for SqliteStore` impl for the sync protocol
//! state: the per-bank mutation journal, opaque cursor
//! tokens, the LWW conflict journal, the dead-letter quarantine, and the
//! client-side change-feed watermark queries. The SQL bodies live in sibling
//! modules (`sqlite_sync_state`, `sqlite_sync_history`, `sync_records`).
//!
//! ## Owns
//! - The `SyncStore for SqliteStore` impl block and its delegation to SQL bodies
//!
//! ## Does not own
//! - Sync state SQL bodies (`sqlite_sync_state`) and history bodies
//!   (`sqlite_sync_history`)
//! - Change-feed SQL bodies (`sync_records`)
//! - Apply/conflict/DLQ policy (see `clio-sync`)
//! - Postgres sync SQL (`postgres_sync`)
//!
//! ## Boundary
//!
//! Changes to SQLite sync SQL should normally require changes in the body
//! modules. Changes to sync protocol semantics should not require changes here.
//!
//! Keep this module focused on the SQLite `SyncStore` impl surface.

use crate::sqlite::SqliteStore;
use crate::sync_store::{
    DeadLetterStatus, JournalAppendOutcome, SyncConflictRow, SyncDeadLetterRow, SyncFeedRow,
    SyncJournalRow, SyncStore,
};
use crate::{BeliefStore, FeedRecord, PersonaStore};
use clio_types::{
    AmError, BeliefObject, ConfidenceEntry, FailureRecord, MemoryItem, PeerClose,
    PersonaPreference, PersonaStableEntry, TaskRecord, TripleEndOutcome,
};

#[path = "sqlite_sync_history.rs"]
mod history;
#[path = "sqlite_sync_state.rs"]
pub(crate) mod state;

impl SyncStore for SqliteStore {
    fn journal_append(&self, row: &SyncJournalRow) -> Result<JournalAppendOutcome, AmError> {
        crate::sync_records::journal_append_sqlite(self, row, false)
    }

    fn journal_get(
        &self,
        bank_id: &str,
        sync_mutation_id: &str,
    ) -> Result<Option<SyncJournalRow>, AmError> {
        state::journal_get_sqlite(self, bank_id, sync_mutation_id)
    }

    fn journal_page_since(
        &self,
        bank_id: &str,
        since_seq: i64,
        limit: usize,
        max_bytes: usize,
    ) -> Result<Vec<SyncJournalRow>, AmError> {
        state::journal_page_since_sqlite(self, bank_id, since_seq, limit, max_bytes)
    }

    fn journal_max_seq(&self, bank_id: &str) -> Result<i64, AmError> {
        state::journal_max_seq_sqlite(self, bank_id)
    }

    fn journal_apply_guard_hit(
        &self,
        bank_id: &str,
        entity_kind: &str,
        entity_id: &str,
        op: &str,
        content_hash: &str,
    ) -> Result<bool, AmError> {
        state::journal_apply_guard_hit_sqlite(
            self,
            bank_id,
            entity_kind,
            entity_id,
            op,
            content_hash,
        )
    }

    fn cursor_get(&self, bank_id: &str, peer_label: &str) -> Result<Option<String>, AmError> {
        state::cursor_get_sqlite(self, bank_id, peer_label)
    }

    fn cursor_set(&self, bank_id: &str, peer_label: &str, token: &str) -> Result<(), AmError> {
        state::cursor_set_sqlite(self, bank_id, peer_label, token)
    }

    fn conflict_insert(&self, row: &SyncConflictRow) -> Result<(), AmError> {
        state::conflict_insert_sqlite(self, row)
    }

    fn conflict_list(&self, bank_id: &str, limit: usize) -> Result<Vec<SyncConflictRow>, AmError> {
        state::conflict_list_sqlite(self, bank_id, limit)
    }

    fn conflict_count(&self, bank_id: &str) -> Result<i64, AmError> {
        state::conflict_count_sqlite(self, bank_id)
    }

    fn dead_letter_open(&self, row: &SyncDeadLetterRow) -> Result<(), AmError> {
        state::dead_letter_open_sqlite(self, row, false)
    }

    fn dead_letter_open_refused(&self, row: &SyncDeadLetterRow) -> Result<bool, AmError> {
        crate::refused_push::dead_letter_open_refused_sqlite(self, row)
    }

    fn dead_letter_status(
        &self,
        bank_id: &str,
        sync_mutation_id: &str,
    ) -> Result<Option<DeadLetterStatus>, AmError> {
        state::dead_letter_status_sqlite(self, bank_id, sync_mutation_id)
    }

    fn dead_letter_ack_skip(
        &self,
        bank_id: &str,
        sync_mutation_id: &str,
        at: &str,
    ) -> Result<bool, AmError> {
        state::dead_letter_ack_skip_sqlite(self, bank_id, sync_mutation_id, at)
    }

    fn dead_letter_list(
        &self,
        bank_id: &str,
        status: DeadLetterStatus,
        limit: usize,
    ) -> Result<Vec<SyncDeadLetterRow>, AmError> {
        state::dead_letter_list_sqlite(self, bank_id, status, limit)
    }

    fn dead_letter_open_banks(&self, sync_mutation_id: &str) -> Result<Vec<String>, AmError> {
        state::dead_letter_open_banks_sqlite(self, sync_mutation_id)
    }

    fn dead_letter_count(&self, bank_id: &str, status: DeadLetterStatus) -> Result<i64, AmError> {
        state::dead_letter_count_sqlite(self, bank_id, status)
    }

    fn subject_is_shredded(&self, bank_id: &str, subject_id: &str) -> Result<bool, AmError> {
        state::subject_is_shredded_sqlite(self, bank_id, subject_id)
    }

    fn subject_key_slot(&self, bank_id: &str, subject_id: &str) -> Result<String, AmError> {
        self.with_conn(|conn| {
            crate::subject_slot::live_subject_slot_sqlite(conn, bank_id, subject_id)
        })
    }

    fn persona_context_erased(&self, bank_id: &str) -> Result<bool, AmError> {
        state::persona_context_erased_sqlite(self, bank_id)
    }

    fn feed_items(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<SyncFeedRow>, AmError> {
        crate::sync_records::feed_items_sqlite(self, bank_id, since, limit)
    }

    fn feed_assoc(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<SyncFeedRow>, AmError> {
        crate::sync_records::feed_assoc_sqlite(self, bank_id, since, limit)
    }

    fn feed_triples(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<SyncFeedRow>, AmError> {
        crate::sync_records::feed_triples_sqlite(self, bank_id, since, limit)
    }

    fn feed_persona_stable(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<(String, FeedRecord<PersonaStableEntry>)>, AmError> {
        crate::sync_records::feed_persona_stable_sqlite(self, bank_id, since, limit)
    }

    fn feed_persona_preferences(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<(String, FeedRecord<PersonaPreference>)>, AmError> {
        crate::sync_records::feed_persona_prefs_sqlite(self, bank_id, since, limit)
    }

    fn feed_beliefs(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<(String, FeedRecord<BeliefObject>)>, AmError> {
        crate::sync_records::feed_beliefs_sqlite(self, bank_id, since, limit)
    }

    fn persona_stable_current(
        &self,
        bank_id: &str,
        attr_key: &str,
    ) -> Result<Option<PersonaStableEntry>, AmError> {
        Ok(self
            .stable_history(bank_id, attr_key)?
            .into_iter()
            .rev()
            .find(|entry| entry.valid_until.is_none()))
    }

    fn persona_stable_put(&self, entry: &PersonaStableEntry, actor: &str) -> Result<(), AmError> {
        self.put_stable_entry(entry, actor)
    }

    fn persona_preference_current(
        &self,
        bank_id: &str,
        attr_key: &str,
    ) -> Result<Option<PersonaPreference>, AmError> {
        self.get_preference(bank_id, attr_key)
    }

    fn persona_preference_put(&self, pref: &PersonaPreference, actor: &str) -> Result<(), AmError> {
        self.put_preference_state(pref, actor)
    }

    fn belief_get(&self, bank_id: &str, belief_id: &str) -> Result<Option<BeliefObject>, AmError> {
        self.get_belief(bank_id, belief_id)
    }

    fn belief_by_proposition(
        &self,
        bank_id: &str,
        proposition_key: &str,
    ) -> Result<Option<BeliefObject>, AmError> {
        self.find_belief_by_proposition(bank_id, proposition_key)
    }

    fn belief_create(&self, belief: &BeliefObject, actor: &str) -> Result<(), AmError> {
        self.create_belief(belief, actor)
    }

    fn belief_append(
        &self,
        bank_id: &str,
        belief_id: &str,
        entry: &ConfidenceEntry,
        actor: &str,
        context: Option<&str>,
    ) -> Result<(), AmError> {
        self.append_confidence_with_context(bank_id, belief_id, entry, actor, context)
    }

    fn feed_tasks(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<(String, FeedRecord<TaskRecord>)>, AmError> {
        history::feed_tasks_sqlite(self, bank_id, since, limit)
    }

    fn feed_failures(
        &self,
        bank_id: &str,
        since: &str,
        limit: usize,
    ) -> Result<Vec<(String, FeedRecord<FailureRecord>)>, AmError> {
        history::feed_failures_sqlite(self, bank_id, since, limit)
    }

    fn task_current(&self, bank_id: &str, task_id: &str) -> Result<Option<TaskRecord>, AmError> {
        crate::HistoryStore::get_task(self, bank_id, task_id)
    }

    fn task_put(
        &self,
        item: &MemoryItem,
        draft: &TaskRecord,
        actor: &str,
    ) -> Result<TaskRecord, AmError> {
        crate::HistoryStore::commit_task_upsert(self, item, draft, actor)
    }

    fn failure_by_attempt(
        &self,
        bank_id: &str,
        task_id: &str,
        attempt_n: i64,
    ) -> Result<Option<FailureRecord>, AmError> {
        history::failure_by_attempt_sqlite(self, bank_id, task_id, attempt_n)
    }

    fn failure_put(
        &self,
        item: &MemoryItem,
        draft: &FailureRecord,
        actor: &str,
    ) -> Result<FailureRecord, AmError> {
        crate::HistoryStore::commit_failure_record(self, item, draft, actor)
    }

    fn triple_end_peer(&self, close: &PeerClose<'_>) -> Result<TripleEndOutcome, AmError> {
        let fact = close.fact;
        let (end, recorded) = crate::triple_map::held_close::peer_end(close);
        let subject = fact.subject.as_deref().unwrap_or_default();
        let predicate = fact.predicate.as_deref().unwrap_or_default();
        let object = fact.object.as_deref();
        self.triple_end_impl(
            &fact.bank_id,
            subject,
            predicate,
            object,
            &end,
            &recorded,
            Some(close),
        )
    }

    fn belief_merge_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        context: &str,
        corrected: Option<i64>,
        actor: &str,
    ) -> Result<crate::ContextMerge, AmError> {
        self.merge_belief_context(bank_id, belief_id, context, corrected, actor)
    }
}

#[cfg(test)]
#[path = "sqlite_sync_tests.rs"]
pub(crate) mod sqlite_sync_tests;
