// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the write set that reaches every site sealing
//! under a subject key, and for the key rows those writes meet.
//!
//! ## Owns
//! - `SlotStore`, what a scenario needs from a backend, and its SQLite form
//! - One write per single-operation site and per batch entry
//! - The own-key and erased-marker row fixtures
//! - `on_sqlite`, which runs a scenario that opens one database again
//! - `refused_step`, which names the step at which a write meets a held write lock
//!
//! ## Does not own
//! - What the writes must leave behind (`subject_slot_tests`)
//! - Guards of writes that seal nothing (`subject_slot_guard_tests`)
//!
//! ## Boundary
//!
//! A new write that seals subject content should normally add an entry to the
//! write set here.
//!
//! Test-only. Never compiled into production builds.

use super::{begin_subject_write, record_subject_key_sqlite, subject_is_shredded_sqlite};
use crate::audit_model::CorrectionSpec;
use crate::bank_slot::subject_bank_slot;
use crate::batch_model::{BatchStore, BatchWrite};
use crate::batch_test_support_tests::{item, triple, triple_item};
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::dek::{DekProvider, LocalDevKms};
use crate::dek_envelope::CiphertextEnvelope;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::history_store::HistoryStore;
use crate::migrate::IntoAmError;
use crate::sqlite::SqliteStore;
use crate::sqlite::sqlite_history_tests::{failure_draft, item as episodic, task_draft};
use crate::store::Store;
use crate::sync_store::SyncStore;
use crate::test_unique::scratch_dir;
use clio_types::{AmError, BeliefObject, EpisodicType, MemoryItem, TripleRecord};
use std::sync::Arc;
use std::time::Duration;

/// One write by name, with what it returned.
pub(crate) type Outcome = (&'static str, Result<(), AmError>);

/// A subject without a shared key row.
pub(crate) const NO_REFS: [&str; 0] = [];

pub(crate) const LATER: &str = "2026-07-01T00:00:00Z";

/// What a scenario needs from a backend. A statement names its parameter
/// `$1`, which both backends bind to the first value.
pub(crate) trait SlotStore:
    Store + BatchStore + BeliefStore + HistoryStore + SyncStore
{
    fn keys(&self) -> &dyn DekProvider;
    fn sql(&self, statement: &str);
    /// Every string the first column of `query` holds.
    fn strings(&self, query: &str, param: &str) -> Vec<String>;
    fn correct_context(&self, bank: &str, belief_id: &str, text: &str) -> Result<(), AmError>;
    /// The key-row write alone, in a transaction of its own.
    fn record_key(&self, bank: &str, subject: &str, dek_ref: &str) -> Result<(), AmError>;
    fn erased(&self, bank: &str, subject: &str) -> bool;
}

impl SlotStore for SqliteStore {
    fn keys(&self) -> &dyn DekProvider {
        self.kms().as_ref()
    }

    // A row a fixture takes back leaves no bytes in the file.
    fn sql(&self, statement: &str) {
        self.with_secure_delete(|conn| conn.execute_batch(statement).am("test sql"))
            .unwrap();
    }

    fn strings(&self, query: &str, param: &str) -> Vec<String> {
        self.with_conn(|conn| {
            conn.prepare(query)
                .am("test prepare")?
                .query_map([param], |r| r.get(0))
                .am("test query")?
                .collect::<Result<_, _>>()
                .am("test rows")
        })
        .unwrap()
    }

    fn correct_context(&self, bank: &str, belief_id: &str, text: &str) -> Result<(), AmError> {
        self.correct_belief_context(bank, belief_id, text, "a better value", "agent")
    }

    fn record_key(&self, bank: &str, subject: &str, dek_ref: &str) -> Result<(), AmError> {
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "test begin")?;
            let recorded = record_subject_key_sqlite(&tx, bank, subject, dek_ref, "t2");
            tx.commit().am("test commit")?;
            recorded
        })
    }

    fn erased(&self, bank: &str, subject: &str) -> bool {
        self.with_conn(|conn| subject_is_shredded_sqlite(conn, bank, subject))
            .unwrap()
    }
}

/// Run `scenario` with an opener of one SQLite file and one key store, so it can
/// open them again and meet the open-time passes.
pub(crate) fn on_sqlite(scenario: impl FnOnce(&dyn Fn() -> SqliteStore)) {
    let dir = scratch_dir("slot-reopen");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    scenario(&|| SqliteStore::open(&dir.join("clio.db"), Arc::clone(&kms)).unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

/// The step at which `write` on `store` is refused while `other` holds the
/// write lock of the same file. A begin step means the write takes the lock
/// before it reads, so no other connection commits between its read and its
/// write.
pub(crate) fn refused_step<T: std::fmt::Debug>(
    store: &SqliteStore,
    other: &SqliteStore,
    write: impl FnOnce() -> Result<T, AmError>,
) -> String {
    store
        .with_conn(|conn| conn.busy_timeout(Duration::ZERO).am("test timeout"))
        .unwrap();
    let refused = other.with_conn(|conn| {
        let _held = begin_subject_write(conn, "test begin")?;
        Ok(write().unwrap_err())
    });
    let message = refused.unwrap().message;
    message.split(':').next().unwrap().to_owned()
}

/// Give `bank` a live key of its own for `subject` and return its slot.
pub(crate) fn give_own_key(store: &impl SlotStore, bank: &str, subject: &str) -> String {
    let slot = subject_bank_slot(store.keys(), bank, subject).unwrap();
    store.sql(&format!(
        "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
         VALUES ('{bank}', '{subject}', '{slot}', 'unset', 't0')"
    ));
    slot
}

/// Mark the row of the pair erased and keep its key, so only the marker can
/// refuse a write.
pub(crate) fn shred_own_key(store: &impl SlotStore, bank: &str, subject: &str) {
    store.sql(&format!(
        "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
         WHERE bank_id = '{bank}' AND subject_id = '{subject}'"
    ));
}

/// Mark the shared row of `subject` erased, creating it when it is missing, and
/// with it the row of each bank that uses the shared slot.
pub(crate) fn shred_shared_key(store: &impl SlotStore, subject: &str) {
    store.sql(&format!(
        "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
         WHERE slot = '{subject}'"
    ));
    store.sql(&format!(
        "INSERT INTO subject_keys (subject_id, dek_ref, status, shredded_at, created_at)
         VALUES ('{subject}', 'gone', 'shredded', 't1', 't0')
         ON CONFLICT (subject_id) DO UPDATE SET status = 'shredded', shredded_at = 't1'"
    ));
}

/// The refs in `subject_keys` for `subject`.
pub(crate) fn shared_refs(store: &impl SlotStore, subject: &str) -> Vec<String> {
    store.strings(
        "SELECT dek_ref FROM subject_keys WHERE subject_id = $1",
        subject,
    )
}

/// Each stored subject envelope of `bank`, sorted.
pub(crate) fn envelopes(store: &impl SlotStore, bank: &str) -> Vec<String> {
    let mut stored = store.strings(
        "SELECT content_ciphertext FROM items WHERE bank_id = $1
         UNION ALL SELECT object_ciphertext FROM triples WHERE bank_id = $1
         UNION ALL SELECT definition_cipher FROM task_records WHERE bank_id = $1
         UNION ALL SELECT steps_cipher FROM task_records WHERE bank_id = $1
         UNION ALL SELECT what_failed_cipher FROM failure_records WHERE bank_id = $1
         UNION ALL SELECT lesson_cipher FROM failure_records WHERE bank_id = $1
         UNION ALL SELECT proposition_ciphertext FROM beliefs WHERE bank_id = $1
         UNION ALL SELECT context_cipher FROM beliefs
           WHERE bank_id = $1 AND context_cipher IS NOT NULL",
        bank,
    );
    stored.sort_unstable();
    stored
}

/// The slot each stored subject envelope of `bank` names.
pub(crate) fn envelope_slots(store: &impl SlotStore, bank: &str) -> Vec<String> {
    envelopes(store, bank)
        .iter()
        .map(|raw| {
            CiphertextEnvelope::from_storage_string(raw)
                .unwrap()
                .subject_id
        })
        .collect()
}

pub(crate) fn semantic(bank: &str, subject: &str, id: &str) -> MemoryItem {
    let mut new = item(&format!("{bank}-{id}"), bank);
    new.subject_id = subject.to_owned();
    new
}

fn edge_of(bank: &str, subject: &str, id: &str) -> (MemoryItem, TripleRecord) {
    let mut carrier = triple_item(&format!("{bank}-{id}"), bank);
    carrier.subject_id = subject.to_owned();
    let mut edge = triple(bank, &carrier.id);
    edge.subject = id.to_owned();
    (carrier, edge)
}

pub(crate) fn belief(bank: &str, subject: &str, id: &str) -> BeliefObject {
    let mut new = mk_belief(&format!("{bank}-{id}"), bank, subject);
    new.proposition = format!("proposition {id}");
    new.context = Some(format!("context {id}"));
    new
}

fn history_item(bank: &str, subject: &str, id: &str, kind: EpisodicType) -> MemoryItem {
    let mut new = episodic(
        &format!("{bank}-{id}"),
        bank,
        kind,
        kind == EpisodicType::Failure,
    );
    new.subject_id = subject.to_owned();
    new
}

/// The rows the later writes correct, update, or revise.
pub(crate) fn seed(store: &impl SlotStore, bank: &str, subject: &str) {
    for id in ["to-correct", "to-update", "to-upsert"] {
        let prior = semantic(bank, subject, id);
        store.create_memory_item(&prior, "agent").unwrap();
    }
    let unit_id = format!("hub-distill:{bank}:revised");
    let first = hub_item(bank, &unit_id, subject, "revised", &[]);
    let unit = record(bank, &unit_id, "revised", &[]);
    store.commit_distilled_unit(&first, &unit, "agent").unwrap();
    store
        .create_belief(&belief(bank, subject, "seeded"), "agent")
        .unwrap();
}

/// One write per single-operation site, each with its own outcome.
fn single_writes(store: &impl SlotStore, bank: &str, subject: &str) -> Vec<Outcome> {
    let mut updated = semantic(bank, subject, "to-update");
    updated.gist = Some("updated gist".into());
    let correction = CorrectionSpec {
        bank_id: bank.to_owned(),
        prior_item_id: format!("{bank}-to-correct"),
        new_item: semantic(bank, subject, "corrected"),
        reason: "a better value".into(),
        actor: "agent".into(),
        timestamp: LATER.into(),
    };
    let (carrier, edge) = edge_of(bank, subject, "triple");
    let task = history_item(bank, subject, "task", EpisodicType::Task);
    let mut task_record = task_draft(bank, &task.id);
    task_record.subject_id = subject.to_owned();
    let failure = history_item(bank, subject, "failure", EpisodicType::Failure);
    let mut failure_record = failure_draft(bank, &failure.id, 1);
    failure_record.subject_id = subject.to_owned();
    let unit_id = format!("hub-distill:{bank}:new");
    let mut revision = record(bank, &format!("hub-distill:{bank}:revised"), "revised", &[]);
    revision.revision = 2;
    revision.distilled_at = LATER.into();
    let revised = hub_item(
        bank,
        &revision.current_revision_item_id(),
        subject,
        "revised",
        &[],
    );
    vec![
        (
            "item",
            store.create_memory_item(&semantic(bank, subject, "item"), "agent"),
        ),
        ("update", store.update_memory_item(&updated, "agent")),
        ("correction", store.correct_item(&correction).map(drop)),
        (
            "triple",
            store
                .commit_triple_add(&carrier, &edge, false, "agent")
                .map(drop),
        ),
        (
            "task",
            store
                .commit_task_upsert(&task, &task_record, "agent")
                .map(drop),
        ),
        (
            "failure",
            store
                .commit_failure_record(&failure, &failure_record, "agent")
                .map(drop),
        ),
        (
            "distilled unit",
            store.commit_distilled_unit(
                &hub_item(bank, &unit_id, subject, "new", &[]),
                &record(bank, &unit_id, "new", &[]),
                "agent",
            ),
        ),
        (
            "distilled revision",
            store.revise_distilled_unit(&revision, &revised, "agent"),
        ),
        (
            "belief",
            store.create_belief(&belief(bank, subject, "belief"), "agent"),
        ),
        (
            "belief context",
            store.correct_context(bank, &format!("{bank}-seeded"), "corrected context"),
        ),
    ]
}

/// One batch per write that seals subject content, each with its own outcome.
fn batch_writes(store: &impl SlotStore, bank: &str, subject: &str) -> Vec<Outcome> {
    let actor = || "agent".to_owned();
    // It closes the newest active item of the subject, so it starts later.
    let mut canonical = semantic(bank, subject, "batch-canonical");
    canonical.valid_from = LATER.into();
    canonical.tx_from = LATER.into();
    let (carrier, edge) = edge_of(bank, subject, "batch-triple");
    let task = history_item(bank, subject, "batch-task", EpisodicType::Task);
    let mut task_record = task_draft(bank, &task.id);
    task_record.subject_id = subject.to_owned();
    let failure = history_item(bank, subject, "batch-failure", EpisodicType::Failure);
    let mut failure_record = failure_draft(bank, &failure.id, 2);
    failure_record.subject_id = subject.to_owned();
    [
        (
            "batch item",
            BatchWrite::CreateItem {
                item: semantic(bank, subject, "batch-item"),
                actor: actor(),
            },
        ),
        (
            "batch upsert",
            BatchWrite::UpsertMemoryItem {
                item: semantic(bank, subject, "to-upsert"),
                actor: actor(),
            },
        ),
        (
            "batch triple",
            BatchWrite::CommitTriple {
                item: carrier,
                edge,
                supersede: false,
                actor: actor(),
            },
        ),
        (
            "batch task",
            BatchWrite::CommitTaskUpsert {
                item: task,
                record: task_record,
                actor: actor(),
            },
        ),
        (
            "batch failure",
            BatchWrite::CommitFailureRecord {
                item: failure,
                record: failure_record,
                actor: actor(),
            },
        ),
        (
            "batch belief",
            BatchWrite::CreateBelief {
                belief: belief(bank, subject, "batch-belief"),
                actor: actor(),
            },
        ),
        (
            "batch canonical put",
            BatchWrite::CanonicalPut {
                item: canonical,
                key: "key".into(),
                actor: actor(),
            },
        ),
    ]
    .into_iter()
    .map(|(name, write)| (name, store.apply_batch(&[write])))
    .collect()
}

pub(crate) fn all_writes(store: &impl SlotStore, bank: &str, subject: &str) -> Vec<Outcome> {
    let mut outcomes = single_writes(store, bank, subject);
    outcomes.extend(batch_writes(store, bank, subject));
    outcomes
}
