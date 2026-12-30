// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a sealed persona or belief
//! context the key store cannot read is a failure, never a record without a
//! context, on SQLite and Postgres.
//!
//! ## Owns
//! - The change feeds a push reads
//! - The reads an export, an import plan, and a sync apply use
//! - The writes that read the stored context first
//!
//! ## Does not own
//! - What an erasure does to a context
//!
//! ## Boundary
//!
//! A new reader of a sealed persona or belief context should add a step here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::{BatchStore, BatchWrite};
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::continuous::ContinuousStore;
use crate::db_url::postgres_url_from_env;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::persona_store::PersonaStore;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use clio_types::{
    AmError, BeliefObject, ConfidenceEntry, ErrorCode, PersonaPreference, PersonaStableEntry,
    SourceType,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroizing;

const EPOCH: &str = "1970-01-01T00:00:00Z";
const FIRST: &str = "2026-01-01T00:00:00Z";
const NEWER: &str = "2026-02-01T00:00:00Z";
const WHY: &str = "why recorded";
const STABLE: &str = "communication_style";
const PREFERENCE: &str = "brevity_affinity";

/// While armed, every sealed context is unreadable: the persona and belief
/// columns and the carrier body of an item. Values and propositions still open,
/// as when one read of many fails.
#[derive(Debug, Default)]
pub(crate) struct ContextLockedKms {
    inner: LocalDevKms,
    locked: AtomicBool,
}

impl ContextLockedKms {
    pub(crate) fn lock(&self, locked: bool) {
        self.locked.store(locked, Ordering::Relaxed);
    }
}

impl DekProvider for ContextLockedKms {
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
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        let context = field.ends_with(".context") || field == "item.content";
        if self.locked.load(Ordering::Relaxed) && context {
            return Err(AmError::new(ErrorCode::Internal, "key store is locked"));
        }
        self.inner.decrypt(field, row_id, envelope)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.inner.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

fn stable(bank: &str, as_of: &str, context: Option<&str>) -> PersonaStableEntry {
    PersonaStableEntry {
        bank_id: bank.into(),
        key: STABLE.into(),
        value: "direct".into(),
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: context.map(str::to_owned),
        admission_score: 0.8,
        as_of: as_of.into(),
        valid_until: None,
    }
}

fn preference(bank: &str, as_of: &str, context: Option<&str>) -> PersonaPreference {
    PersonaPreference {
        bank_id: bank.into(),
        key: PREFERENCE.into(),
        value: 0.5,
        trend: 0.5,
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: context.map(str::to_owned),
        admission_score: 0.8,
        as_of: as_of.into(),
    }
}

/// A bank with a stable entry, a preference and a belief, each with a context.
fn seed(store: &(impl PersonaStore + BeliefStore)) -> (String, String) {
    let (bank, belief) = (unique("b-context"), unique("bel-context"));
    let entry = stable(&bank, FIRST, Some(WHY));
    store.put_stable_entry(&entry, "seed").unwrap();
    let pref = preference(&bank, FIRST, Some(WHY));
    store.put_preference_state(&pref, "seed").unwrap();
    let object = BeliefObject {
        context: Some(WHY.into()),
        ..mk_belief(&belief, &bank, &unique("subj"))
    };
    store.create_belief(&object, "seed").unwrap();
    (bank, belief)
}

/// Every step must report the key store it could not read.
pub(crate) fn assert_all_fail(steps: &[(&str, Result<(), AmError>)]) {
    let passed: Vec<&str> = steps
        .iter()
        .filter(|(_, r)| !matches!(r, Err(e) if e.code == ErrorCode::Internal))
        .map(|(name, _)| *name)
        .collect();
    assert!(
        passed.is_empty(),
        "read a locked context as absent: {passed:?}"
    );
}

fn check_reads<S>(store: &S, kms: &ContextLockedKms)
where
    S: PersonaStore + BeliefStore + SyncStore + ContinuousStore,
{
    let (bank, belief) = seed(store);
    kms.lock(true);
    assert_all_fail(&[
        (
            "stable feed",
            store.feed_persona_stable(&bank, EPOCH, 9).map(drop),
        ),
        (
            "preference feed",
            store.feed_persona_preferences(&bank, EPOCH, 9).map(drop),
        ),
        ("belief feed", store.feed_beliefs(&bank, EPOCH, 9).map(drop)),
        (
            "persona document",
            store.get_persona_document(&bank).map(drop),
        ),
        (
            "preference",
            store.get_preference(&bank, PREFERENCE).map(drop),
        ),
        (
            "stable history",
            store.stable_history(&bank, STABLE).map(drop),
        ),
        ("belief", store.get_belief(&bank, &belief).map(drop)),
        ("belief list", store.list_beliefs(&bank).map(drop)),
        (
            "unopened persona",
            store.unopened_persona_contexts(&bank).map(drop),
        ),
        (
            "unopened belief",
            store.unopened_belief_contexts(&bank).map(drop),
        ),
        (
            "series",
            store
                .continuous_series(&bank, PREFERENCE, None, 9)
                .map(drop),
        ),
    ]);
}

fn check_writes<S>(
    store: &S,
    kms: &ContextLockedKms,
    correct: impl Fn(&str, &str) -> Result<(), AmError>,
) where
    S: PersonaStore + BeliefStore + BatchStore,
{
    let (bank, belief) = seed(store);
    let entry = ConfidenceEntry::new("2026-07-01", 0.5, "turn_2", SourceType::AgentInferred)
        .expect("entry");
    let batch = BatchWrite::PutStableEntry {
        entry: stable(&bank, NEWER, None),
        actor: "agent".into(),
    };
    kms.lock(true);
    let steps = vec![
        (
            "stable write",
            store.put_stable_entry(&stable(&bank, NEWER, None), "agent"),
        ),
        ("batch stable write", store.apply_batch(&[batch])),
        (
            "preference write",
            store.put_preference_state(&preference(&bank, NEWER, None), "agent"),
        ),
        ("context correction", correct(&bank, &belief)),
        (
            "append with context",
            store.append_confidence_with_context(&bank, &belief, &entry, "agent", Some(WHY)),
        ),
    ];
    kms.lock(false);
    let document = store.get_persona_document(&bank).unwrap();
    let current = &document.stable[0];
    assert_eq!(
        current.context.as_deref(),
        Some(WHY),
        "the current version lost it"
    );
    assert_eq!(current.as_of, FIRST);
    assert_all_fail(&steps);
}

pub(crate) fn sqlite() -> (Arc<ContextLockedKms>, SqliteStore) {
    let kms = Arc::new(ContextLockedKms::default());
    let store = SqliteStore::open_in_memory(Arc::clone(&kms) as _).unwrap();
    (kms, store)
}

pub(crate) fn pg() -> (ScopedSchema, Arc<ContextLockedKms>, PostgresStore) {
    let schema = ScopedSchema::new(&postgres_url_from_env());
    let kms = Arc::new(ContextLockedKms::default());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms) as _).unwrap();
    (schema, kms, store)
}

#[test]
fn sqlite_reads_fail_on_a_context_the_key_store_cannot_read() {
    let (kms, store) = sqlite();
    check_reads(&store, &kms);
}

#[test]
fn postgres_reads_fail_on_a_context_the_key_store_cannot_read() {
    let (_schema, kms, store) = pg();
    check_reads(&store, &kms);
}

/// `foreign` is a second handle on the database of `own` with another key store.
/// Only what it sealed is named, and nothing once the key is destroyed.
fn check_unopened<S>(own: &S, foreign: &S)
where
    S: PersonaStore + BeliefStore + SyncStore,
{
    let (bank, _) = seed(own);
    let shut = PersonaPreference {
        key: "shut".into(),
        ..preference(&bank, FIRST, Some(WHY))
    };
    foreign.put_preference_state(&shut, "seed").unwrap();
    // Two versions of one key are one name.
    for as_of in [FIRST, NEWER] {
        let entry = PersonaStableEntry {
            key: "shut".into(),
            ..stable(&bank, as_of, Some(WHY))
        };
        foreign.put_stable_entry(&entry, "seed").unwrap();
    }
    let belief = unique("bel-shut");
    let other = BeliefObject {
        proposition: "another proposition".into(),
        ..mk_belief(&belief, &bank, &unique("subj"))
    };
    own.create_belief(&other, "seed").unwrap();
    foreign
        .belief_merge_context(&bank, &belief, WHY, None, "seed")
        .unwrap();

    let persona = own.unopened_persona_contexts(&bank).unwrap();
    assert_eq!(persona, ["preference shut", "stable entry shut"]);
    assert_eq!(own.unopened_belief_contexts(&bank).unwrap(), [belief]);
}

#[test]
fn sqlite_names_the_contexts_it_cannot_open() {
    let path = std::env::temp_dir().join(format!("{}.db", unique("clio-contexts")));
    let open = || SqliteStore::open(&path, Arc::new(LocalDevKms::new())).unwrap();
    check_unopened(&open(), &open());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn postgres_names_the_contexts_it_cannot_open() {
    let schema = ScopedSchema::new(&postgres_url_from_env());
    let open = || PostgresStore::open(schema.url(), Arc::new(LocalDevKms::new())).unwrap();
    check_unopened(&open(), &open());
}

/// A destroyed key is not a locked one: the record still reads, without it.
#[test]
fn sqlite_a_destroyed_key_reads_as_no_context() {
    let (kms, store) = sqlite();
    let (bank, _) = seed(&store);
    let slot = crate::bank_slot(kms.as_ref(), &bank).unwrap();
    kms.destroy_dek(&slot).unwrap();
    let pref = store.get_preference(&bank, PREFERENCE).unwrap().unwrap();
    assert_eq!(pref.context, None);
    assert_eq!(
        store.unopened_persona_contexts(&bank).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn sqlite_writes_keep_a_context_the_key_store_cannot_read() {
    let (kms, store) = sqlite();
    check_writes(&store, &kms, |bank, id| {
        store.correct_belief_context(bank, id, "new", "reason", "agent")
    });
}

#[test]
fn postgres_writes_keep_a_context_the_key_store_cannot_read() {
    let (_schema, kms, store) = pg();
    check_writes(&store, &kms, |bank, id| {
        store.correct_belief_context(bank, id, "new", "reason", "agent")
    });
}
