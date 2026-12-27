// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for one change of every entity kind that belongs
//! to one data subject, each carrying the same marker text, for the tests that
//! ask whose a stored copy is and what an erasure leaves of it.
//!
//! ## Owns
//! - [`Subject`]: the local records the changes need, and the changes
//! - Storing a change the way a serving node does, and erasing the subject
//!
//! ## Does not own
//! - The owner and erasure assertions (`copy_owner_tests`,
//!   `copy_owner_erase_tests`)
//!
//! ## Boundary
//!
//! A new entity kind normally requires a change here. A new rule should not.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::apply_freshness::test_engine;
use crate::apply::{ApplyOutcome, apply_mutation_guarded_relaying};
use crate::apply_fixtures::{edge, env, item};
use crate::client::client_tests::paired_key;
use crate::client_feed_package_fixtures::{belief, failure_record, stable_entry, task_record};
use crate::credential_fixtures::unique_name;
use crate::envelope_fixtures::seal_content_for;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM,
    ENTITY_KIND_PERSONA, ENTITY_KIND_TASK, ENTITY_KIND_TRIPLE, OP_ARCHIVE, OP_INVALIDATE,
    OP_UPSERT, SyncMutation,
};
use clio_store::{
    AssocEdgeRecord, AssocKind, ComplianceStore, CopyTable, DekProvider, Store, SubjectEraseSpec,
    SyncStore, explicit_id,
};
use clio_types::{
    BeliefObject, EpisodicType, EpistemicKind, FailureRecord, ItemKind, MemoryItem,
    PersonaStableEntry, SourceType, TaskRecord, TripleRecord,
};
use serde_json::{Value, json};

pub(crate) const STAMP: &str = "2026-01-01T00:00:00Z";

/// The kinds of change [`Subject::change`] builds. A triple close comes from a
/// sender that names its subject, and from an earlier one that does not.
pub(crate) const CHANGES: [&str; 8] = [
    ENTITY_KIND_ITEM,
    ENTITY_KIND_BELIEF,
    ENTITY_KIND_TASK,
    ENTITY_KIND_FAILURE,
    ENTITY_KIND_ASSOC,
    ENTITY_KIND_TRIPLE,
    EARLIER_TRIPLE,
    ENTITY_KIND_PERSONA,
];

/// A triple close whose sender named no subject.
pub(crate) const EARLIER_TRIPLE: &str = "triple of an earlier sender";

/// One data subject in one bank, under names no other test on a shared database
/// uses, with the items and the triple its edge and its close refer to.
pub(crate) struct Subject {
    pub(crate) bank: String,
    pub(crate) id: String,
    /// Text only the subject's own changes carry.
    pub(crate) marker: String,
}

impl Subject {
    pub(crate) fn seed(store: &impl Store) -> Self {
        Self::seed_as(store, unique_name("bank"), unique_name("subject"))
    }

    /// The subject `id` in `bank`, for a test that has one in two banks.
    pub(crate) fn seed_as(store: &dyn Store, bank: String, id: String) -> Self {
        let subject = Self {
            bank,
            id,
            marker: unique_name("marker"),
        };
        for end in ["source", "target"] {
            store
                .create_memory_item(&subject.item(end, None), "seed")
                .expect("endpoint");
        }
        let triple = TripleRecord {
            id: subject.name("triple"),
            bank_id: subject.bank.clone(),
            item_id: subject.name("carrier"),
            subject: "svc".into(),
            predicate: "uses".into(),
            object: subject.marker.clone(),
            epistemic_kind: EpistemicKind::Fact,
            source_type: None,
            confidence: None,
            valid_from: STAMP.into(),
            valid_until: None,
            tx_from: STAMP.into(),
            tx_until: None,
            snapshot_ref: None,
            gist_ref: None,
            context: None,
            created_at: STAMP.into(),
            updated_at: None,
        };
        let carrier = subject.item("carrier", Some(EpisodicType::Triple));
        store
            .commit_triple_add(&carrier, &triple, true, "seed")
            .expect("triple");
        subject
    }

    /// A record id of this subject.
    pub(crate) fn name(&self, record: &str) -> String {
        format!("{}-{record}", self.bank)
    }

    fn item(&self, id: &str, episodic: Option<EpisodicType>) -> MemoryItem {
        let mut item = item(&self.bank, &self.name(id), &self.id, STAMP, &self.marker);
        if episodic.is_some() {
            item.kind = ItemKind::Episodic;
            item.category = None;
        }
        if episodic == Some(EpisodicType::Failure) {
            item.epistemic_kind = EpistemicKind::Belief;
            item.source_type = Some(SourceType::AgentInferred);
        }
        item.episodic_type = episodic;
        item
    }

    /// The change of one of [`CHANGES`] as a node that opened it reads it. Its
    /// entity id holds the marker where a caller chooses that id.
    pub(crate) fn change(&self, name: &str) -> SyncMutation {
        let chosen = self.name(&self.marker);
        let (bank_id, subject_id) = (self.bank.clone(), self.id.clone());
        let json = |record: Result<Value, _>| record.expect("serialize record");
        let close = json!({"subject": "svc", "predicate": "uses", "object": self.marker});
        let (kind, entity, content) = match name {
            ENTITY_KIND_ITEM => {
                let item = self.item("item", None);
                (name, item.id.clone(), json(serde_json::to_value(item)))
            }
            ENTITY_KIND_BELIEF => {
                let id = self.name("belief");
                let belief = BeliefObject {
                    bank_id,
                    subject_id,
                    proposition: self.marker.clone(),
                    ..belief(&id)
                };
                (name, id, json(serde_json::to_value(belief)))
            }
            ENTITY_KIND_TASK => {
                let item = self.item("task-carrier", Some(EpisodicType::Task));
                let task = TaskRecord {
                    bank_id,
                    subject_id,
                    item_id: item.id.clone(),
                    ..task_record(&chosen, &self.name("task"))
                };
                (name, chosen, json!({"item": item, "task": task}))
            }
            ENTITY_KIND_FAILURE => {
                let item = self.item("failure-carrier", Some(EpisodicType::Failure));
                let failure = FailureRecord {
                    bank_id,
                    subject_id,
                    item_id: item.id.clone(),
                    ..failure_record(&chosen, &chosen)
                };
                (name, chosen, json!({"item": item, "failure": failure}))
            }
            ENTITY_KIND_ASSOC => {
                let (source, target) = (self.name("source"), self.name("target"));
                // The id of a link a caller made holds the relationship text.
                let id = explicit_id(&bank_id, &source, &target, &self.marker);
                let edge = AssocEdgeRecord {
                    assoc_kind: AssocKind::Explicit,
                    relationship: Some(self.marker.clone()),
                    ..edge(&bank_id, &id, &source, &target, STAMP)
                };
                (name, id, json(serde_json::to_value(edge)))
            }
            ENTITY_KIND_TRIPLE => {
                let mut close = close;
                close["subject_id"] = json!(subject_id);
                (name, self.name("peer-triple"), close)
            }
            EARLIER_TRIPLE => (ENTITY_KIND_TRIPLE, self.name("peer-triple"), close),
            ENTITY_KIND_PERSONA => {
                let entry = PersonaStableEntry {
                    context: Some(self.marker.clone()),
                    ..stable_entry(&chosen)
                };
                (name, chosen, json!({"record": "stable", "entry": entry}))
            }
            other => panic!("no change of kind {other}"),
        };
        let op = if kind == ENTITY_KIND_TRIPLE {
            OP_INVALIDATE
        } else {
            OP_UPSERT
        };
        let id = self.name(&format!("change {name}"));
        env(&id, &self.bank, kind, &entity, op, STAMP, "dev-a", content)
    }

    /// Erase the subject on this node.
    pub(crate) fn erase(&self, store: &impl ComplianceStore) {
        // A fresh salt per run: no assertion reads the subject hash.
        let salt = rand::random::<[u8; 32]>();
        store
            .erase_subject(&SubjectEraseSpec {
                bank_id: &self.bank,
                subject_id: &self.id,
                request_id: &self.name("request"),
                legal_basis: "GDPR_ART_17",
                reason_code: "COMPLIANCE_CRYPTO_SHRED",
                deleted_at: "2026-09-17T11:00:00Z",
                salt: &salt,
                slot: None,
                banks: None,
            })
            .expect("erase");
    }
}

/// `opened` as the network carries it: sealed under the shared key, with an
/// opaque entity id where the id is caller text, or as it is.
pub(crate) fn wire(opened: &SyncMutation, sealed: bool) -> SyncMutation {
    let mut wire = opened.clone();
    if !sealed {
        return wire;
    }
    if !matches!(
        opened.entity_kind.as_str(),
        ENTITY_KIND_ITEM | ENTITY_KIND_BELIEF | ENTITY_KIND_TRIPLE
    ) {
        wire.entity_id = "handle".into();
    }
    seal_content_for(wire, &paired_key(), opened.content_value())
}

/// Store `opened` in one table the way a serving node that read it does: an
/// applied change is journaled, a refused one is quarantined.
pub(crate) fn store_copy(
    store: &(impl Store + SyncStore),
    kms: &dyn DekProvider,
    table: CopyTable,
    mut opened: SyncMutation,
    sealed: bool,
) {
    if table == CopyTable::DeadLetter {
        // No kind has this effect, so every change with it is refused.
        opened.op = OP_ARCHIVE.into();
    }
    let wire = wire(&opened, sealed);
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    let envelope = serde_json::to_string(&wire).expect("envelope");
    let result = apply_mutation_guarded_relaying(&engine, None, None, &opened, &envelope, &wire)
        .expect("apply");
    assert_eq!(
        result.outcome == ApplyOutcome::Applied,
        table == CopyTable::Journal,
        "{} {:?}",
        opened.entity_kind,
        result.outcome
    );
}
