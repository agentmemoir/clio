// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres atomic batch executor:
//! committing every pre-validated batch write inside ONE transaction with
//! drop-rollback.
//!
//! ## Owns
//! - `BatchStore for PostgresStore` (all-or-nothing commit)
//!
//! ## Does not own
//! - Gating/`$ref` resolution (callers stage admitted payloads)
//! - The per-op SQL (tx-scoped helpers in the domain modules)
//!
//! ## Boundary
//!
//! Changes to batch commit ordering or rollback behavior should normally
//! require changes here. Changes to single-op SQL should not require changes here.
//!
//! Keep this module focused on the Postgres batch executor.

use crate::batch_model::{BatchStore, BatchWrite, MAX_BATCH_OPS};
use crate::belief_store::{seal_belief_context, seal_proposition};
use crate::belief_tx::{
    append_confidence_postgres_tx, create_belief_postgres_tx, validate_append,
    validate_belief_create,
};
use crate::history_store::{seal_history_text, seal_steps};
use crate::item_persist::{require_actor, seal_dual};
use crate::item_update::update_memory_item_postgres_tx;
use crate::memtree_erasures::item_task;
use crate::migrate::IntoAmError;
use crate::opaque_item_persist::put_opaque_item_postgres_tx;
use crate::persona_store::{
    preference_row_id, seal_persona_context, seal_persona_value, stable_row_id, unique_persona_id,
};
use crate::postgres::PostgresStore;
use crate::postgres_assoc::{put_assoc_edge_tx, record_audit_event_tx};
use crate::postgres_history_write::{commit_failure_record_tx, commit_task_upsert_tx};
use crate::postgres_memory::{
    active_item_id_by_subject_tx, create_memory_item_tx, lock_subject_write_tx,
};
use crate::postgres_persona::{put_preference_state_tx_audited, put_stable_entry_tx_audited};
use crate::postgres_subject_slot::lock_subject_set_tx;
use crate::postgres_triple::commit_triple_add_tx;
use crate::postgres_triple_read::invalidate_item_tx;
use crate::subject_slot::SubjectKey;
use clio_types::{AmError, ErrorCode, MemoryItem};
use std::collections::BTreeSet;

impl PostgresStore {
    /// Validate an admitted carrier item and seal it under the key slot of its
    /// bank and subject (batch prelude).
    fn seal_item(
        &self,
        tx: &mut postgres::Transaction<'_>,
        item: &MemoryItem,
    ) -> Result<(String, SubjectKey), AmError> {
        item.validate()?;
        let subject_key = self.subject_key(tx, &item.bank_id, &item.subject_id)?;
        let cipher = seal_dual(self.kms().as_ref(), &item.id, &subject_key.slot, item)?;
        Ok((cipher, subject_key))
    }
}

impl BatchStore for PostgresStore {
    fn apply_batch(&self, writes: &[BatchWrite]) -> Result<(), AmError> {
        if writes.len() > MAX_BATCH_OPS {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("batch exceeds the {MAX_BATCH_OPS}-operation cap"),
            ));
        }
        self.with_client(|client| {
            let mut tx = client.transaction().am("batch begin")?;
            lock_subject_set_tx(&mut tx, |tx| {
                let mut subjects: BTreeSet<String> =
                    stored_subjects(tx, writes)?.into_iter().collect();
                subjects.extend(batch_subject_ids(writes).into_iter().map(str::to_owned));
                Ok(subjects)
            })?;
            for write in writes {
                apply_one(self, &mut tx, write)?;
            }
            tx.commit().am("batch commit")?;
            Ok(())
        })
    }
}

fn batch_subject_ids(writes: &[BatchWrite]) -> Vec<&str> {
    let mut subject_ids = writes
        .iter()
        .filter_map(|write| match write.inner() {
            BatchWrite::PutOpaqueItem { item, .. } => Some(item.subject_id.as_str()),
            BatchWrite::CreateBelief { belief, .. } => Some(belief.subject_id.as_str()),
            _ => write.created_item().map(|item| item.subject_id.as_str()),
        })
        .collect::<Vec<_>>();
    subject_ids.sort_unstable();
    subject_ids.dedup();
    subject_ids
}

/// The subjects of the stored rows a write locks beside the subjects it names:
/// the ends of an edge, the row an opaque item replaces, the item of an audit
/// event, and the belief an entry extends. They join the up-front, sorted lock set, because an erasure takes the
/// lock of a subject before it locks rows.
fn stored_subjects(
    tx: &mut postgres::Transaction<'_>,
    writes: &[BatchWrite],
) -> Result<Vec<String>, AmError> {
    let mut items = Vec::new();
    let mut noted = Vec::new();
    let mut beliefs = Vec::new();
    for write in writes {
        match write.inner() {
            BatchWrite::PutAssocEdge { edge, .. } => {
                items.extend([edge.source_id.as_str(), edge.target_id.as_str()]);
            }
            BatchWrite::PutOpaqueItem { item, .. } => items.push(item.id.as_str()),
            BatchWrite::AuditEvent { item_id, .. } => noted.extend(item_id.as_deref()),
            BatchWrite::AppendBeliefConfidence { belief_id, .. } => {
                beliefs.push(belief_id.as_str());
            }
            _ => {}
        }
    }
    let mut subjects = crate::postgres_assoc::endpoint_subjects(tx, &items)?;
    let rows = tx
        .query(
            "SELECT subject_id FROM beliefs WHERE id = ANY($1) AND subject_id IS NOT NULL
             UNION SELECT subject_id FROM items WHERE id = ANY($2) AND subject_id IS NOT NULL",
            &[&beliefs, &noted],
        )
        .am("batch belief and note subjects")?;
    subjects.extend(rows.iter().map(|row| row.get::<_, String>(0)));
    Ok(subjects)
}

/// Execute one pre-validated write inside the open batch transaction.
#[allow(clippy::too_many_lines)]
fn apply_one(
    store: &PostgresStore,
    tx: &mut postgres::Transaction<'_>,
    write: &BatchWrite,
) -> Result<(), AmError> {
    match write {
        BatchWrite::InTask { task_id, write } => {
            apply_one(store, tx, write)?;
            item_task::set_postgres(tx, item_task::target(write)?, task_id)
        }
        BatchWrite::CreateItem { item, actor } => {
            let (cipher, subject_key) = store.seal_item(tx, item)?;
            create_memory_item_tx(tx, item, &cipher, &subject_key.dek_ref, actor)
        }
        BatchWrite::CanonicalPut { item, key, actor } => {
            lock_subject_write_tx(tx, &item.subject_id)?;
            let prior = active_item_id_by_subject_tx(tx, &item.bank_id, &item.subject_id)?
                .filter(|prior| prior != &item.id);
            if let Some(prior_id) = &prior {
                invalidate_item_tx(
                    tx,
                    &item.bank_id,
                    prior_id,
                    &item.valid_from,
                    &item.tx_from,
                    Some(&item.id),
                    actor,
                )?;
            }
            let (cipher, subject_key) = store.seal_item(tx, item)?;
            create_memory_item_tx(tx, item, &cipher, &subject_key.dek_ref, actor)?;
            record_audit_event_tx(
                tx,
                &item.bank_id,
                "canonical_put",
                Some(&item.id),
                actor,
                &serde_json::json!({
                    "key": key,
                    "superseded_item_id": prior,
                    "admission_score": item.admission_score
                }),
            )
        }
        BatchWrite::CommitTriple {
            item,
            edge,
            supersede,
            actor,
        } => {
            item.validate()?;
            edge.validate()?;
            if item.id != edge.item_id || item.bank_id != edge.bank_id {
                return Err(AmError::new(
                    ErrorCode::InvalidArgument,
                    "triple item_id/bank_id must match carrier MemoryItem",
                ));
            }
            if item.episodic_type != Some(clio_types::EpisodicType::Triple) {
                return Err(AmError::new(
                    ErrorCode::InvalidArgument,
                    "triple carrier item must have episodic_type=triple",
                ));
            }
            let (cipher, subject_key) = store.seal_item(tx, item)?;
            let object_cipher = crate::triple_cipher::seal_object(
                store.kms().as_ref(),
                &edge.id,
                &subject_key.slot,
                &edge.object,
            )?;
            let seal = crate::triple_cipher::TripleSeal {
                carrier: &cipher,
                object: &object_cipher,
                dek_ref: &subject_key.dek_ref,
            };
            commit_triple_add_tx(tx, item, edge, *supersede, actor, &seal)?;
            Ok(())
        }
        BatchWrite::CloseItem {
            bank_id,
            item_id,
            valid_until,
            tx_until,
            replacement_id,
            actor,
        } => {
            invalidate_item_tx(
                tx,
                bank_id,
                item_id,
                valid_until,
                tx_until,
                replacement_id.as_deref(),
                actor,
            )?;
            Ok(())
        }
        BatchWrite::CommitTaskUpsert {
            item,
            record,
            actor,
        } => {
            let (cipher, subject_key) = store.seal_item(tx, item)?;
            let definition = seal_history_text(
                store.kms().as_ref(),
                "task.definition",
                &record.id,
                &subject_key.slot,
                &record.definition,
            )?;
            let steps = seal_steps(
                store.kms().as_ref(),
                "task.steps",
                &record.id,
                &subject_key.slot,
                &record.steps,
            )?;
            commit_task_upsert_tx(
                tx,
                item,
                record,
                actor,
                &cipher,
                &subject_key.dek_ref,
                &definition,
                &steps,
            )?;
            Ok(())
        }
        BatchWrite::CommitFailureRecord {
            item,
            record,
            actor,
        } => {
            let (cipher, subject_key) = store.seal_item(tx, item)?;
            let what_failed = seal_history_text(
                store.kms().as_ref(),
                "failure.what_failed",
                &record.id,
                &subject_key.slot,
                &record.what_failed,
            )?;
            let lesson = seal_history_text(
                store.kms().as_ref(),
                "failure.lesson",
                &record.id,
                &subject_key.slot,
                &record.lesson,
            )?;
            commit_failure_record_tx(
                tx,
                item,
                record,
                actor,
                &cipher,
                &subject_key.dek_ref,
                &what_failed,
                &lesson,
            )?;
            Ok(())
        }
        BatchWrite::PutStableEntry { entry, actor } => {
            entry.validate()?;
            require_actor(actor)?;
            let slot = crate::bank_slot::bank_slot(store.kms().as_ref(), &entry.bank_id)?;
            let dek_ref = store.kms().ensure_dek(&slot)?;
            let id = unique_persona_id("pse", &entry.bank_id, &entry.key);
            let row_id = stable_row_id(&entry.bank_id, &entry.key, &entry.as_of, &id);
            let cipher =
                seal_persona_value(store.kms().as_ref(), &row_id, &entry.bank_id, &entry.value)?;
            let context_cipher = seal_persona_context(
                store.kms().as_ref(),
                &row_id,
                &entry.bank_id,
                entry.context.as_deref(),
            )?;
            put_stable_entry_tx_audited(
                tx,
                store.kms().as_ref(),
                entry,
                &id,
                &cipher,
                &dek_ref,
                context_cipher.as_deref(),
                actor,
            )
        }
        BatchWrite::PutAssocEdge { edge, .. } => {
            if edge.id.is_empty() || edge.bank_id.is_empty() {
                return Err(AmError::new(
                    ErrorCode::InvalidArgument,
                    "assoc edge id and bank_id are required",
                ));
            }
            if !(0.0..=1.0).contains(&edge.weight) {
                return Err(AmError::new(
                    ErrorCode::OutOfRange,
                    "assoc edge weight must be in 0.0..=1.0",
                ));
            }
            put_assoc_edge_tx(tx, edge)
        }
        BatchWrite::UpsertMemoryItem { item, actor } => {
            let (cipher, _) = store.seal_item(tx, item)?;
            update_memory_item_postgres_tx(tx, item, &cipher, actor)
        }
        BatchWrite::PutOpaqueItem { item, .. } => put_opaque_item_postgres_tx(tx, item),
        BatchWrite::PutPreferenceState { preference, actor } => {
            preference.validate()?;
            require_actor(actor)?;
            let context_cipher = seal_persona_context(
                store.kms().as_ref(),
                &preference_row_id(&preference.bank_id, &preference.key),
                &preference.bank_id,
                preference.context.as_deref(),
            )?;
            put_preference_state_tx_audited(
                tx,
                store.kms().as_ref(),
                preference,
                context_cipher.as_deref(),
                actor,
            )
        }
        BatchWrite::CreateBelief { belief, actor } => {
            validate_belief_create(belief, actor)?;
            let subject_key = store.subject_key(tx, &belief.bank_id, &belief.subject_id)?;
            let cipher = seal_proposition(
                store.kms().as_ref(),
                &belief.id,
                &subject_key.slot,
                &belief.proposition,
            )?;
            let context_cipher = seal_belief_context(
                store.kms().as_ref(),
                &belief.id,
                &subject_key.slot,
                belief.context.as_deref(),
            )?;
            let key = crate::belief_key::stored_key(store.kms().as_ref(), &belief.proposition)?;
            create_belief_postgres_tx(
                tx,
                belief,
                &cipher,
                context_cipher.as_deref(),
                &subject_key.dek_ref,
                &key,
                actor,
            )
        }
        BatchWrite::AppendBeliefConfidence {
            bank_id,
            belief_id,
            entry,
            actor,
        } => {
            validate_append(bank_id, entry, actor)?;
            append_confidence_postgres_tx(tx, bank_id, belief_id, entry, actor, None, None)
        }
        BatchWrite::AuditEvent {
            bank_id,
            operation,
            item_id,
            actor,
            detail,
        } => record_audit_event_tx(tx, bank_id, operation, item_id.as_deref(), actor, detail),
    }
}

#[cfg(test)]
#[path = "batch_postgres_pg_tests.rs"]
mod batch_postgres_pg_tests;

#[cfg(test)]
#[path = "batch_postgres_lock_tests.rs"]
mod batch_postgres_lock_tests;
