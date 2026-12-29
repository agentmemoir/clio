// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding which audit, hygiene-log, and sync
//! conflict rows keep the free text a caller wrote, in a bank an erasure works
//! in.
//!
//! ## Owns
//! - The rule: a row keeps its text only when it is about the bank itself, or
//!   every record it is about is still stored
//! - The operations that are about a bank and not about a record
//! - The detail keys that hold free text, as the rewrite SQL also lists them
//! - Which items count as erased, and the statement that blanks their columns
//! - Which rows of a bank hold persona content or attribute values, which name no
//!   subject
//! - The remedy an operator reads when the audit trigger refuses the rewrite
//!
//! ## Does not own
//! - The SQL that reads the stored records and rewrites the rows
//!   (`sqlite_erase_notes`, `postgres_erase::note_purge`)
//! - Where an explicit edge id is cut (`assoc`)
//!
//! ## Boundary
//!
//! Changes to which rows keep their text should normally require changes here.
//! Changes to the rewrite SQL should not.

use crate::assoc::cut_explicit_id;
use crate::copy_owner::PERSONA_JOURNAL;
use crate::erase_sync_copies::{ERASED_SYNC_PAYLOAD, KIND_ITEM, SyncErasure};
use crate::memtree_erasures::erased_items;
use clio_types::AmError;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Replacement for a free-text note about an erased record.
pub(crate) const ERASED_NOTE: &str = "[erased]";

/// Detail keys that hold caller free text. The rewrite SQL of each backend and
/// the audit triggers list the same keys.
pub(crate) const NOTE_KEYS: [&str; 4] = ["reason", "note", "relationship", "edge_id"];

/// Operations about a bank or its configuration. Their rows name no record, so
/// they keep their text. Any other operation, also one added later, counts as
/// an operation about a record.
const BANK_OPERATIONS: [&str; 5] = [
    "assoc_reinforce",
    "compliance_erase",
    "continuous_observe",
    "hub_distill_complete",
    "hub_distill_enqueue",
];

/// Takes the id out of the conflicts of a bank (`$1`) that name a task or failure the
/// bank does not store. The id is text a caller chose, and the record can be one
/// an erasure destroyed.
pub(crate) const BLANK_LOST_CONFLICTS: &str = "UPDATE sync_conflicts
    SET entity_id = '[erased]', winner_mutation_id = 'local:[erased]'
    WHERE bank_id = $1 AND (
      (entity_kind = 'task' AND NOT EXISTS (SELECT 1 FROM task_records AS t
        WHERE t.bank_id = sync_conflicts.bank_id AND t.task_id = sync_conflicts.entity_id))
      OR (entity_kind = 'failure' AND NOT EXISTS (SELECT 1 FROM failure_records AS f
        WHERE f.bank_id = sync_conflicts.bank_id AND f.id = sync_conflicts.entity_id)))";

/// Takes the key out of every persona conflict of a bank (`$1`). Persona rows name
/// no subject, so the purge of a bank's persona copies takes all of them.
pub(crate) const BLANK_PERSONA_CONFLICTS: &str = "UPDATE sync_conflicts
    SET entity_id = '[erased]', winner_mutation_id = 'local:[erased]'
    WHERE bank_id = $1 AND entity_kind = 'persona'";

/// The tables that hold the values of a bank's continuous attributes, in the order an
/// erasure deletes from them: an observation holds its state row to its commit, so the
/// rows it stores beside are among the ones the next statements find.
pub(crate) const CONTINUOUS_TABLES: [&str; 2] = ["continuous_state", "continuous_observations"];

/// The audit rows of a bank (`$1`) that can hold an observed value.
pub(crate) const OBSERVATION_ROWS: &str = "SELECT id, detail_json FROM audit_events
    WHERE bank_id = $1 AND item_id IS NULL AND operation IN ('continuous_observe', 'correct')";

/// Whether the detail of one of [`OBSERVATION_ROWS`] still holds its value.
pub(crate) fn holds_value(detail: &str) -> bool {
    serde_json::from_str(detail).is_ok_and(|detail: Value| detail["observed_value"].is_number())
}

/// Whether a bank (`$1`) holds persona rows, the sealed journal copy of one, or values
/// of its continuous attributes. None of them names a subject.
pub(crate) fn holds_bank_values() -> String {
    let [state, observations] = CONTINUOUS_TABLES;
    format!(
        "SELECT EXISTS (SELECT 1 FROM persona_stable_entries WHERE bank_id = $1)
           OR EXISTS (SELECT 1 FROM persona_preferences WHERE bank_id = $1)
           OR EXISTS (SELECT 1 FROM {state} WHERE bank_id = $1)
           OR EXISTS (SELECT 1 FROM {observations} WHERE bank_id = $1)
           OR EXISTS (SELECT 1 FROM sync_mutations WHERE bank_id = $1 AND {PERSONA_JOURNAL})"
    )
}

/// The audit rows about a belief its bank no longer stores. Only an erasure
/// deletes a belief, so each is about an erased subject. An erasure by an earlier
/// version left the text in them.
pub(crate) const LOST_BELIEF_ROWS: &str = "SELECT id, bank_id, detail_json FROM audit_events
    WHERE epistemic_kind = 'belief'
      AND NOT EXISTS (SELECT 1 FROM beliefs AS b
        WHERE b.bank_id = audit_events.bank_id AND b.id = audit_events.item_id)
      AND NOT EXISTS (SELECT 1 FROM items AS i
        WHERE i.bank_id = audit_events.bank_id AND i.id = audit_events.item_id)";

/// Operations on a subject request all start with this. Their rows name the
/// request, and their reason is a fixed word.
const REQUEST_OPERATIONS: &str = "subject_request_";

/// Blanks the source reference, the discard reason and the hygiene flag note of the
/// erased items of a bank (`$1`), and clears their task id. An erased item can keep
/// its ciphertext, which no key opens.
pub(crate) fn blank_erased_item_notes() -> String {
    let erased = erased_items(&format!(
        "IN (SELECT id FROM items WHERE bank_id = $1
           AND (source_ref <> '{ERASED_NOTE}' OR discard_reason <> '{ERASED_NOTE}'
             OR hygiene_flag <> '{ERASED_NOTE}' OR task_id IS NOT NULL))"
    ));
    format!(
        "UPDATE items SET
           source_ref = CASE WHEN source_ref IS NOT NULL THEN '{ERASED_NOTE}' END,
           discard_reason = CASE WHEN discard_reason IS NOT NULL THEN '{ERASED_NOTE}' END,
           hygiene_flag = CASE WHEN hygiene_flag IS NOT NULL THEN '{ERASED_NOTE}' END,
           task_id = NULL
         WHERE bank_id = $1 AND id IN ({erased})"
    )
}

/// The ids of every item and belief of a bank (`$1`), for [`Stored`].
pub(crate) const RECORD_IDS: &str = "SELECT id FROM items WHERE bank_id = $1
    UNION ALL SELECT id FROM beliefs WHERE bank_id = $1";

/// The items of a bank (`$1`) an erasure took before, for [`Stored`].
pub(crate) fn erased_item_ids() -> String {
    erased_items("IS NOT NULL")
}

/// The records an erasure destroyed in one bank.
#[derive(Debug, Default)]
pub(crate) struct BankNotes<'a> {
    /// Erased items and purged derived items. Their rows stay in `items`.
    pub(crate) items: BTreeSet<&'a str>,
    /// Every erased id but those of `tasks`.
    ids: BTreeSet<&'a str>,
    /// Task ids of erased task records. See `CARRIED_TASK`.
    pub(crate) tasks: BTreeSet<&'a str>,
}

/// The records a bank still stores once the erasure has purged it.
#[derive(Debug, Default)]
pub(crate) struct Stored {
    /// Ids of items and beliefs. An erased item keeps its row.
    pub(crate) records: BTreeSet<String>,
    /// The items among them that an erasure took before.
    pub(crate) erased: BTreeSet<String>,
    /// Endpoints of each link, by link id.
    pub(crate) links: BTreeMap<String, [String; 2]>,
    /// The erased task ids that no record carries.
    pub(crate) free_tasks: BTreeSet<String>,
}

/// Group the erased records by bank. The bank the erasure was asked in is
/// always there: an earlier erasure can have left notes in it.
pub(crate) fn notes_by_bank<'a>(
    erasure: &'a SyncErasure,
    request_bank: &'a str,
) -> BTreeMap<&'a str, BankNotes<'a>> {
    let mut banks: BTreeMap<&str, BankNotes<'_>> = BTreeMap::new();
    banks.entry(request_bank).or_default();
    for (bank, kind, id) in &erasure.entities {
        let notes = banks.entry(bank).or_default();
        if *kind == KIND_ITEM {
            notes.items.insert(id);
        }
        notes.ids.insert(id);
    }
    for (bank, task_id) in &erasure.tasks {
        banks.entry(bank).or_default().tasks.insert(task_id);
    }
    banks
}

/// Name the way out when the audit trigger refuses the rewrite: an earlier Clio
/// version that opens the same database puts its own trigger back, and opening
/// the database with this version replaces it.
pub(crate) fn name_trigger_remedy(mut err: AmError) -> AmError {
    if err.message.contains("append-only") {
        err.message.push_str(
            "; an earlier Clio version may have opened this database and put its audit trigger \
             back. Stop that version, restart this node, then run the erasure again",
        );
    }
    err
}

/// Whether the rewrite would change a row: its detail holds a free-text key or
/// is not a JSON object, or its id holds relationship text. A detail with an
/// escaped NUL counts, because Postgres does not read it as JSON.
pub(crate) fn holds_text(item_id: Option<&str>, detail: &str) -> bool {
    item_id.is_some_and(|id| cut_explicit_id(id).is_some())
        || detail.contains("\\u0000")
        || match serde_json::from_str(detail) {
            Ok(Value::Object(keys)) => NOTE_KEYS
                .iter()
                .any(|key| keys.get(*key).is_some_and(|text| text != ERASED_NOTE)),
            _ => detail.replace(' ', "") != ERASED_SYNC_PAYLOAD,
        }
}

fn names_any(value: &Value, erased: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Value::String(text) => erased(text),
        Value::Array(values) => values.iter().any(|value| names_any(value, erased)),
        Value::Object(keys) => keys.values().any(|value| names_any(value, erased)),
        _ => false,
    }
}

impl BankNotes<'_> {
    fn is_erased(&self, stored: &Stored, id: &str) -> bool {
        self.ids.contains(id) || stored.free_tasks.contains(id) || stored.erased.contains(id)
    }

    fn is_stored(&self, stored: &Stored, id: &str) -> bool {
        stored.records.contains(id) && !self.is_erased(stored, id)
    }

    /// Whether a link is still stored between two records that are still stored.
    pub(crate) fn keeps_link(&self, stored: &Stored, id: &str) -> bool {
        stored
            .links
            .get(id)
            .is_some_and(|ends| ends.iter().all(|end| self.is_stored(stored, end)))
    }

    /// Whether an audit or hygiene-log row keeps its text. A row that names an
    /// erased record never does. A row about the bank does. Any other row does
    /// only when the record or link it is about is still stored, and so is the
    /// source item its detail names. A row whose record cannot be found does
    /// not keep its text: the record can be one an erasure destroyed.
    pub(crate) fn keeps(
        &self,
        stored: &Stored,
        operation: &str,
        item_id: Option<&str>,
        detail: &str,
    ) -> bool {
        let detail: Value = serde_json::from_str(detail).unwrap_or_default();
        let erased = |id: &str| self.is_erased(stored, id);
        if item_id.is_some_and(erased) || names_any(&detail, &erased) {
            return false;
        }
        if BANK_OPERATIONS.contains(&operation) || operation.starts_with(REQUEST_OPERATIONS) {
            return true;
        }
        let source_stays = detail
            .get("source_id")
            .is_none_or(|id| id.as_str().is_some_and(|id| self.is_stored(stored, id)));
        source_stays
            && item_id.is_some_and(|id| self.is_stored(stored, id) || self.keeps_link(stored, id))
    }
}

#[cfg(test)]
#[path = "erase_notes_tests.rs"]
mod erase_notes_tests;

#[cfg(test)]
#[path = "erase_notes_repeat_tests.rs"]
mod erase_notes_repeat_tests;
