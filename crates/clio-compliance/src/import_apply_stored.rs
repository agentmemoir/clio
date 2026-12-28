// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what the target bank already stores under an
//! item id a bundle names, and for skipping the rows an erasure decides.
//!
//! ## Owns
//! - The per-run cache of stored-item lookups
//! - The skip and its note for a row that reaches content an erasure took
//!
//! ## Does not own
//! - The order of planning and what a stored item means for each kind
//!   (`import_apply.rs`, `import_apply_opaque.rs`, `import_rows.rs`)
//! - Which content counts as erased (`clio_store::is_erased_content`)
//!
//! ## Boundary
//!
//! Changes to how the planner looks up a stored item should normally require
//! changes here. Changes to what it does with a live one should not.
//!
//! Keep this module focused on stored-item lookups.

use clio_store::{is_erased_content, is_unreadable_content};
use clio_types::AmError;

use super::Planner;

/// What the target bank stores under one item id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::import) enum StoredItem {
    /// No row.
    Absent,
    /// A row whose content opens.
    Live,
    /// A row whose content an erasure took. No import writes over it.
    Erased,
}

impl Planner<'_> {
    fn stored_item(&mut self, id: &str) -> Result<StoredItem, AmError> {
        if let Some(seen) = self.stored_items.get(id) {
            return Ok(*seen);
        }
        let store = self.args.store;
        let bank = self.args.ctx.bank.as_str();
        let stored = match store.get_memory_item(bank, id) {
            Ok(Some(_)) => StoredItem::Live,
            Ok(None) => StoredItem::Absent,
            Err(err) if is_erased_content(store, bank, id, &err)? => StoredItem::Erased,
            Err(err) => return Err(err),
        };
        self.stored_items.insert(id.to_owned(), stored);
        Ok(stored)
    }

    /// Whether the bank stores a row under `id`, erased or not.
    ///
    /// # Errors
    /// Storage failures, and stored content that is damaged.
    pub(in crate::import) fn item_exists(&mut self, id: &str) -> Result<bool, AmError> {
        Ok(self.stored_item(id)? != StoredItem::Absent)
    }

    /// Whether the bank stores a row under `id` whose content an erasure took.
    /// Damaged content is not erased.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn item_erased(&mut self, id: &str) -> Result<bool, AmError> {
        match self.stored_item(id) {
            Ok(stored) => Ok(stored == StoredItem::Erased),
            Err(err) if is_unreadable_content(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Count and report one bundle row that would write to an erased item.
    pub(super) fn skip_erased(&mut self, what: &str, id: &str) {
        self.skip += 1;
        self.note(format!(
            "{what} {id} restore skipped: an erasure removed the stored content"
        ));
    }
}

#[cfg(test)]
#[path = "import_apply_stored_tests.rs"]
mod import_apply_stored_tests;
