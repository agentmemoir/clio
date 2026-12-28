// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding which sync-derived copies a
//! compliance erasure must blank: the sync journal rows and dead-letter
//! envelopes that name a record the erasure destroyed, or whose plaintext
//! content belongs to the erased subject.
//!
//! ## Owns
//! - [`SyncErasure`], the erased records as the sync copies name them
//!   (`bank_id`, `entity_kind`, `entity_id`), plus the erased subject id
//! - [`CopyBanks`], the banks whose copies one erasure may blank
//! - The dead-letter envelope match shared by the SQLite and Postgres purges
//! - [`CARRIED_TASK`], the one test of whether a task id still names a copy
//! - [`dead_letter_subjects`], the owners of a dead-letter envelope's
//!   plaintext content, shared by the erasure and the restore authority check
//! - [`ERASED_SYNC_PAYLOAD`], the content-free marker written over a purged copy
//!
//! ## Does not own
//! - The purge SQL (`sqlite_erase_triples`, `postgres_erase::triple_purge`)
//! - The persona-context purge, which is bank-scoped (`sqlite_erase_purge`)
//!
//! ## Boundary
//!
//! Changes to which sync copies an erasure reaches should normally require
//! changes here. Changes to the purge SQL should not.

use crate::copy_owner::CopyOwner;
use clio_types::AmError;
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};

/// Content-free marker written over a purged sync journal payload or
/// dead-letter envelope. The row and its bookkeeping stay; the payload does
/// not. A pull skips a journal row that carries it, and a dead-letter reopen
/// never puts content back over it.
pub const ERASED_SYNC_PAYLOAD: &str = r#"{"erased":true}"#;

/// Sync entity kinds an erasure can name, as `sync_mutations.entity_kind`
/// stores them.
pub(crate) const KIND_ITEM: &str = "item";
pub(crate) const KIND_TRIPLE: &str = "triple";
pub(crate) const KIND_ASSOC: &str = "assoc_edge";
pub(crate) const KIND_TASK: &str = "task";
pub(crate) const KIND_FAILURE: &str = "failure";
pub(crate) const KIND_BELIEF: &str = "belief";

/// Finds a record of the bank `$1` that carries the task id `$2`. A task id names a copy
/// of what an erasure destroyed only while this finds none. A record can arrive while the
/// erasure runs, so each step runs this after it has read the rows it judges, or inside
/// the statement that rewrites them.
pub(crate) const CARRIED_TASK: &str =
    "SELECT 1 FROM task_records WHERE bank_id = $1 AND task_id = $2 LIMIT 1";

/// The banks whose sync copies one erasure may read and blank.
#[derive(Debug, Clone, Default)]
pub(crate) enum CopyBanks {
    /// Every bank.
    #[default]
    All,
    /// One bank, erased under a key slot of its own.
    Only(String),
    /// Every bank but these, which keep a live key slot of their own.
    Except(HashSet<String>),
}

impl CopyBanks {
    pub(crate) fn covers(&self, bank_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(bank) => bank == bank_id,
            Self::Except(banks) => !banks.contains(bank_id),
        }
    }
}

/// The records one erasure destroyed, named the way the sync journal and
/// dead-letter rows name them.
#[derive(Debug, Clone, Default)]
pub(crate) struct SyncErasure {
    /// The erased data subject.
    pub(crate) subject_id: String,
    /// The mark a copy that holds this subject as a text name carries.
    pub(crate) text_mark: Option<String>,
    /// The banks whose copies the purge may touch.
    pub(crate) banks: CopyBanks,
    /// `(bank_id, entity_kind, entity_id)` of every erased record.
    pub(crate) entities: Vec<(String, &'static str, String)>,
    /// `(bank_id, task_id)` of every erased task record. Unlike the names in `entities`,
    /// such an id names a copy only while [`CARRIED_TASK`] finds no record.
    pub(crate) tasks: BTreeSet<(String, String)>,
}

impl SyncErasure {
    pub(crate) fn new(subject_id: &str) -> Self {
        Self {
            subject_id: subject_id.to_owned(),
            text_mark: None,
            banks: CopyBanks::All,
            entities: Vec::new(),
            tasks: BTreeSet::new(),
        }
    }

    /// Record erased records of one kind in one bank.
    pub(crate) fn add(
        &mut self,
        bank_id: &str,
        kind: &'static str,
        ids: impl IntoIterator<Item = String>,
    ) {
        self.entities
            .extend(ids.into_iter().map(|id| (bank_id.to_owned(), kind, id)));
    }

    /// Record the task ids of erased task records of one bank.
    pub(crate) fn add_tasks(&mut self, bank_id: &str, ids: impl IntoIterator<Item = String>) {
        self.tasks
            .extend(ids.into_iter().map(|id| (bank_id.to_owned(), id)));
    }

    /// This erasure with the task ids that name copies now among its records. `carried`
    /// runs [`CARRIED_TASK`].
    pub(crate) fn with_free_tasks(
        &self,
        mut carried: impl FnMut(&str, &str) -> Result<bool, AmError>,
    ) -> Result<Self, AmError> {
        let mut now = self.clone();
        for (bank_id, task_id) in &self.tasks {
            if !carried(bank_id, task_id)? {
                now.add(bank_id, KIND_TASK, [task_id.clone()]);
            }
        }
        Ok(now)
    }

    fn names(&self, bank_id: &str, kind: &str, id: &str) -> bool {
        self.entities
            .iter()
            .any(|(b, k, i)| b == bank_id && *k == kind && i == id)
    }

    /// Tells whether an owner recorded on a copy of some bank is the erased
    /// subject, carries the mark of its text name, or is an erased item of that
    /// bank.
    pub(crate) fn owner_match(&self) -> impl Fn(&str, &CopyOwner) -> bool + '_ {
        let items: HashSet<(&str, &str)> = self
            .entities
            .iter()
            .filter(|(_, kind, _)| *kind == KIND_ITEM)
            .map(|(bank_id, _, id)| (bank_id.as_str(), id.as_str()))
            .collect();
        move |bank_id, owner| {
            owner.subjects.contains(&self.subject_id)
                || self
                    .text_mark
                    .as_ref()
                    .is_some_and(|mark| owner.subjects.contains(mark))
                || owner.items.iter().any(|id| items.contains(&(bank_id, id)))
        }
    }

    /// Whether a dead-letter envelope (the whole mutation JSON) in `bank_id`
    /// holds erased content: it names an erased record of that bank, or its
    /// plaintext content is owned by the erased subject. Ownership is read
    /// only where each kind records it: an item's, belief's, or triple's own
    /// `subject_id`, a task's or failure's carrier `item.subject_id`, and an
    /// edge's endpoints. A nested value elsewhere (an item snapshot, say) is
    /// another record's data and never matches. Client ciphertext content
    /// matches only through the record it names.
    pub(crate) fn names_envelope(&self, bank_id: &str, envelope_json: &str) -> bool {
        let Ok(envelope) = serde_json::from_str::<Value>(envelope_json) else {
            return false;
        };
        let Some(kind) = envelope.get("entity_kind").and_then(Value::as_str) else {
            return false;
        };
        if let Some(id) = envelope.get("entity_id").and_then(Value::as_str)
            && self.names(bank_id, kind, id)
        {
            return true;
        }
        let Some(data) = plain_data(&envelope) else {
            return false;
        };
        if kind == KIND_ASSOC {
            return ["source_id", "target_id"].iter().any(|end| {
                data.get(*end)
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.names(bank_id, KIND_ITEM, id))
            });
        }
        plain_owners(kind, data).contains(&self.subject_id)
    }
}

/// Whether a dead letter that records `owner` may hold content of any subject: a
/// graph link with no known subject, a change of another record whose content names
/// no subject while the recorded owner has none, or, when no owner is recorded, a
/// triple change whose sender did not name one or an envelope this server sealed
/// whole. Sealed content is not read here: a recorded owner without a subject tells
/// that the node that opened it found none, and the operation tells that the close of an
/// item holds nothing. Every erasure that covers its bank blanks such a dead letter,
/// because it is never served and nothing can say whose it is. A sync that stores one
/// after an erasure and a restore judge the stored envelope the same way.
#[must_use]
pub fn owner_unknown(owner: Option<&CopyOwner>, envelope_json: &str) -> bool {
    if [ERASED_SYNC_PAYLOAD, crate::REFUSED_SYNC_PAYLOAD].contains(&envelope_json) {
        return false;
    }
    let Ok(envelope) = serde_json::from_str::<Value>(envelope_json) else {
        return owner.is_none();
    };
    let kind = envelope.get("entity_kind").and_then(Value::as_str);
    if let Some(owner) = owner {
        return owner.is_link_without_subject(kind) || holds_unnamed(owner, kind, &envelope);
    }
    match kind {
        Some(KIND_ASSOC) => true,
        // The field is there, so the sender said whose triple it is, or that
        // it is no one's.
        Some(KIND_TRIPLE) => {
            plain_data(&envelope).is_none_or(|data| data.get("subject_id").is_none())
        }
        kind => kind.is_none() || names_no_subject(kind, &envelope),
    }
}

/// Whether a dead letter that records `owner` holds a change that names no subject,
/// which no later pass gives another owner. A graph link is not one, because the items
/// it names can still arrive.
pub(crate) fn unattributable(owner: Option<&CopyOwner>, envelope_json: &str) -> bool {
    let (Some(owner), Ok(envelope)) = (owner, serde_json::from_str::<Value>(envelope_json)) else {
        return false;
    };
    let kind = envelope.get("entity_kind").and_then(Value::as_str);
    kind != Some(KIND_ASSOC) && holds_unnamed(owner, kind, &envelope)
}

/// Whether `owner` has no subject and the envelope can hold content that names none.
fn holds_unnamed(owner: &CopyOwner, kind: Option<&str>, envelope: &Value) -> bool {
    owner.subjects.is_empty()
        && (names_no_subject(kind, envelope)
            || (kind.is_some_and(names_its_subject) && may_hold_sealed(envelope)))
}

/// The kinds of change whose record belongs to no subject. A persona payload can still
/// name one beside its record, and the sync then records that subject as an owner.
pub const OWNERLESS_KINDS: [&str; 2] = ["persona", "tombstone_meta"];

/// Whether the content of a `kind` change names the subject its record belongs to. A
/// persona or tombstone change and a triple have no subject to miss.
fn names_its_subject(kind: &str) -> bool {
    kind != KIND_TRIPLE && !OWNERLESS_KINDS.contains(&kind)
}

/// Whether an envelope holds readable content of a record that belongs to a subject
/// and does not say to which one. The close of an item carries no content.
fn names_no_subject(kind: Option<&str>, envelope: &Value) -> bool {
    let Some(kind) = kind else {
        return false;
    };
    names_its_subject(kind)
        && plain_data(envelope).is_some_and(|data| {
            let empty = data.is_null() || data.as_object().is_some_and(serde_json::Map::is_empty);
            !empty && plain_owners(kind, data).is_empty()
        })
}

/// The rows of one bank a journal purge takes with the subject's own copies:
/// triple changes whose owner is unknown.
pub(crate) const UNKNOWN_JOURNAL: &str = r#"entity_kind = 'triple' AND copy_owner IS NULL
    AND content_sealed <> '{"erased":true}'"#;

/// The data subjects that own a dead-letter envelope's plaintext content, by
/// the rule [`SyncErasure::names_envelope`] erases with. Empty for client
/// ciphertext, an erased marker, an envelope that does not parse, and a kind
/// whose content records no owning subject.
#[must_use]
pub fn dead_letter_subjects(envelope_json: &str) -> Vec<String> {
    let Ok(envelope) = serde_json::from_str::<Value>(envelope_json) else {
        return Vec::new();
    };
    match (
        envelope.get("entity_kind").and_then(Value::as_str),
        plain_data(&envelope),
    ) {
        (Some(kind), Some(data)) => plain_owners(kind, data),
        _ => Vec::new(),
    }
}

/// Whether an envelope holds client ciphertext of a change that can have content. The
/// close of an item has none, and its operation is readable beside the ciphertext. The
/// operation alone decides: a sealed close whose opened content is not empty counts as
/// empty here, while [`names_no_subject`] reads the content of a plain one. The senders
/// of this repository seal an empty object there, with the admission receipt at most.
/// The sync, which has the opened content, keeps none of such a close that arrives
/// after an erasure.
fn may_hold_sealed(envelope: &Value) -> bool {
    let closes_item = envelope["entity_kind"] == KIND_ITEM
        && (envelope["op"] == "invalidate" || envelope["op"] == "discard");
    envelope["content"]["mode"] == "cipher" && !closes_item
}

/// The items a `kind` change of `entity_id` with the payload `data` names. The payload
/// can hold the content of another item than the change, or its carrier, names, so every
/// item it names counts. Only the store can tell the carrier of a triple, so a triple
/// change names none here.
#[must_use]
pub fn named_items(kind: &str, entity_id: &str, data: &Value) -> Vec<String> {
    let text = |holder: Option<&Value>, key: &str| holder?.get(key)?.as_str().map(str::to_owned);
    let named = match kind {
        KIND_ITEM => [Some(entity_id.to_owned()), text(Some(data), "id")],
        KIND_TASK | KIND_FAILURE => [
            text(data.get("item"), "id"),
            text(data.get(kind), "item_id"),
        ],
        KIND_ASSOC => ["source_id", "target_id"].map(|end| text(Some(data), end)),
        _ => [None, None],
    };
    let mut items: Vec<String> = named.into_iter().flatten().collect();
    items.dedup();
    items
}

/// [`named_items`] of the change a dead letter holds.
pub(crate) fn envelope_items(envelope: &Value) -> Vec<String> {
    let text = |key: &str| envelope[key].as_str().unwrap_or_default();
    let data = plain_data(envelope).unwrap_or(&Value::Null);
    named_items(text("entity_kind"), text("entity_id"), data)
}

/// The plaintext `content.data` of an envelope, or `None` for client
/// ciphertext.
fn plain_data(envelope: &Value) -> Option<&Value> {
    envelope
        .get("content")
        .filter(|c| c.get("mode").and_then(Value::as_str) == Some("plain"))
        .and_then(|c| c.get("data"))
}

/// The subjects that own one plaintext payload, read only where each kind
/// records it: an item's, belief's, or triple's own `subject_id`, and a task's or
/// failure's carrier `item.subject_id`. A belief under a generated subject is
/// also owned by its keyed form.
fn plain_owners(kind: &str, data: &Value) -> Vec<String> {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut owners: Vec<String> = match kind {
        KIND_ITEM | KIND_TRIPLE => text(data, "subject_id").into_iter().collect(),
        KIND_BELIEF => text(data, "subject_id")
            .into_iter()
            .chain(crate::journal_seal::journal_subject(data))
            .collect(),
        KIND_TASK | KIND_FAILURE => data
            .get("item")
            .and_then(|item| text(item, "subject_id"))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    owners.dedup();
    owners
}

#[cfg(test)]
#[path = "erase_sync_copies_tests.rs"]
mod erase_sync_copies_tests;
