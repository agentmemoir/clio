// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for naming the audit, hygiene-log, and sync
//! conflict rows whose free text belongs to the records an erasure destroyed.
//!
//! ## Owns
//! - Matching a row to an erased record by its item id, its explicit edge id,
//!   or the source item its detail names
//! - The row's id without relationship text
//! - The remedy an operator reads when the audit trigger refuses the rewrite
//!
//! ## Does not own
//! - The SQL that rewrites the rows (`sqlite_erase_notes`,
//!   `postgres_erase::note_purge`)
//! - Which detail keys are free text (the audit trigger DDL in `sql/`)
//!
//! ## Boundary
//!
//! Changes to which rows describe an erased record should normally require
//! changes here. Changes to the rewrite SQL should not.

use crate::assoc::cut_explicit_id;
use crate::erase_sync_copies::{KIND_ASSOC, KIND_BELIEF, KIND_ITEM, KIND_TRIPLE, SyncErasure};
use clio_types::AmError;
use std::collections::{BTreeMap, BTreeSet};

/// Replacement for a free-text note about an erased record.
pub(crate) const ERASED_NOTE: &str = "[erased]";

/// The erased records of one bank that audit rows name.
#[derive(Debug, Default)]
pub(crate) struct BankNotes<'a> {
    /// Erased items and purged derived items.
    pub(crate) items: BTreeSet<&'a str>,
    /// Every erased id an audit row can carry as its `item_id`.
    ids: BTreeSet<&'a str>,
}

/// Group the erased records by bank.
pub(crate) fn notes_by_bank(erasure: &SyncErasure) -> BTreeMap<&str, BankNotes<'_>> {
    let mut banks: BTreeMap<&str, BankNotes<'_>> = BTreeMap::new();
    for (bank, kind, id) in &erasure.entities {
        let notes = banks.entry(bank).or_default();
        if *kind == KIND_ITEM {
            notes.items.insert(id);
        }
        if [KIND_ITEM, KIND_BELIEF, KIND_TRIPLE, KIND_ASSOC].contains(kind) {
            notes.ids.insert(id);
        }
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

impl BankNotes<'_> {
    /// Whether an audit row describes an erased record. An edge row matches
    /// through either endpoint, so the row of an edge removed before the
    /// erasure still matches.
    pub(crate) fn describes(&self, item_id: Option<&str>, detail: &str) -> bool {
        item_id.is_some_and(|id| self.ids.contains(id) || self.bare_edge_id(id).is_some())
            || serde_json::from_str::<serde_json::Value>(detail).is_ok_and(|detail| {
                detail
                    .get("source_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| self.items.contains(id))
            })
    }

    /// The id of an explicit edge that was erased or has an erased endpoint,
    /// without its relationship text. An import into another bank adds the same
    /// suffix to the edge id and the item id, but not to the endpoints inside the
    /// edge id, so an endpoint also matches with a suffix the edge id ends in. This is the only judge of that cut: the audit triggers
    /// accept any cut before a separator.
    pub(crate) fn bare_edge_id<'i>(&self, id: &'i str) -> Option<&'i str> {
        cut_explicit_id(id, |end| {
            let imported = format!("{end}#");
            self.ids.contains(id)
                || self.items.contains(end)
                || self
                    .items
                    .range(imported.as_str()..)
                    .take_while(|item| item.starts_with(&imported))
                    .any(|item| id.ends_with(&item[end.len()..]))
        })
    }
}

#[cfg(test)]
#[path = "erase_notes_tests.rs"]
mod erase_notes_tests;
