// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding which sync-derived copies a
//! compliance erasure must blank: the sync journal rows and dead-letter
//! envelopes that name a record the erasure destroyed, or that carry the
//! erased subject's content.
//!
//! ## Owns
//! - [`SyncErasure`], the per-bank set of erased records as the sync copies
//!   name them (`entity_kind`, `entity_id`), plus the erased subject id
//! - The dead-letter envelope match shared by the SQLite and Postgres purges
//!
//! ## Does not own
//! - The purge SQL (`sqlite_erase_purge`, `sqlite_erase_triples`,
//!   `postgres_erase`)
//! - The persona-context purge, which is bank-scoped (`sqlite_erase_purge`)
//!
//! ## Boundary
//!
//! Changes to which sync copies an erasure reaches should normally require
//! changes here. Changes to the purge SQL should not.

use serde_json::Value;

/// Sync entity kinds an erasure can name, as `sync_mutations.entity_kind`
/// stores them.
pub(crate) const KIND_ITEM: &str = "item";
pub(crate) const KIND_TRIPLE: &str = "triple";
pub(crate) const KIND_ASSOC: &str = "assoc_edge";
pub(crate) const KIND_TASK: &str = "task";
pub(crate) const KIND_FAILURE: &str = "failure";
pub(crate) const KIND_BELIEF: &str = "belief";

/// The records one bank's erasure destroyed, named the way the sync journal
/// and dead-letter rows name them.
#[derive(Debug, Default)]
pub(crate) struct SyncErasure {
    /// The erased data subject.
    pub(crate) subject_id: String,
    /// `(entity_kind, entity_id)` of every erased record in the bank.
    pub(crate) entities: Vec<(&'static str, String)>,
}

impl SyncErasure {
    pub(crate) fn new(subject_id: &str) -> Self {
        Self {
            subject_id: subject_id.to_owned(),
            entities: Vec::new(),
        }
    }

    /// Record erased records of one kind.
    pub(crate) fn add(&mut self, kind: &'static str, ids: impl IntoIterator<Item = String>) {
        self.entities.extend(ids.into_iter().map(|id| (kind, id)));
    }

    fn names(&self, kind: &str, id: &str) -> bool {
        self.entities.iter().any(|(k, i)| *k == kind && i == id)
    }

    /// Whether a dead-letter envelope (the whole mutation JSON) holds erased
    /// content: it names an erased record, or its plaintext content names the
    /// erased subject at any depth (a task or failure carries it on the nested
    /// carrier item) or names an erased item as an edge endpoint. Client
    /// ciphertext content matches only through the record it names.
    pub(crate) fn names_envelope(&self, envelope_json: &str) -> bool {
        let Ok(envelope) = serde_json::from_str::<Value>(envelope_json) else {
            return false;
        };
        let field = |name: &str| envelope.get(name).and_then(Value::as_str);
        if let (Some(kind), Some(id)) = (field("entity_kind"), field("entity_id"))
            && self.names(kind, id)
        {
            return true;
        }
        envelope
            .get("content")
            .is_some_and(|content| self.content_names(content))
    }

    fn content_names(&self, value: &Value) -> bool {
        match value {
            Value::Object(map) => map.iter().any(|(key, v)| {
                let text = v.as_str();
                (key == "subject_id" && text == Some(self.subject_id.as_str()))
                    || ((key == "source_id" || key == "target_id")
                        && text.is_some_and(|id| self.names(KIND_ITEM, id)))
                    || self.content_names(v)
            }),
            Value::Array(values) => values.iter().any(|v| self.content_names(v)),
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "erase_sync_copies_tests.rs"]
mod erase_sync_copies_tests;
