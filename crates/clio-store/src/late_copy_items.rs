// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the items a sync copy names: whether an erasure
//! purged the stored content of one, read in the transaction that stores the copy.
//!
//! ## Owns
//! - `purged_sqlite` / `purged_postgres`: whether an item of the copy has no content
//! - `lock_items`: the Postgres row locks that order the write of a copy with the
//!   purge of an item it names
//!
//! ## Does not own
//! - Which items a copy names, and what becomes of the copy (`late_copy`)
//! - The purge of the items (`sqlite_erase_purge`, `postgres_erase::derived_purge`)
//!
//! ## Boundary
//!
//! Changes to how a purged item is recognized or locked for a sync copy should
//! normally require changes here. Changes to the subjects of a copy should not.
//!
//! Keep this module focused on the items of a sync copy.

use super::LateCopy;
use crate::migrate::IntoAmError;
use clio_types::AmError;
use std::collections::BTreeSet;

impl LateCopy<'_> {
    /// Add the items a journal payload names, for a caller that opened it.
    pub(crate) fn holding(mut self, items: Vec<String>) -> Self {
        self.items.extend(items);
        self
    }
}

/// Whether an erasure purged an item `copy` names. The purge can take an item of a
/// subject that is not erased, so no subject of the copy tells it.
///
/// # Errors
/// Storage failures.
pub(super) fn purged_sqlite(
    tx: &rusqlite::Transaction<'_>,
    copy: &LateCopy<'_>,
) -> Result<bool, AmError> {
    for (item, bank) in named(copy) {
        let purged = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM items
                 WHERE id = ?1 AND bank_id = ?2 AND content_ciphertext IS NULL)",
                [item, bank],
                |row| row.get(0),
            )
            .am("late copy item read")?;
        if purged {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The Postgres twin of [`purged_sqlite`], for a caller that holds [`lock_items`].
///
/// # Errors
/// Storage failures.
pub(super) fn purged_postgres(
    tx: &mut postgres::Transaction<'_>,
    copy: &LateCopy<'_>,
) -> Result<bool, AmError> {
    let (items, banks): (Vec<&str>, Vec<&str>) = named(copy).unzip();
    if items.is_empty() {
        return Ok(false);
    }
    tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM items i
         JOIN unnest($1::text[], $2::text[]) AS n (id, bank_id)
           ON i.id = n.id AND i.bank_id = n.bank_id
         WHERE i.content_ciphertext IS NULL)",
        &[&items, &banks],
    )
    .map(|row| row.get(0))
    .am("late copy item read")
}

/// Lock the items `copies` name until `tx` commits, in one order. The purge of one
/// then waits for the write and finds the copy, or the write waits for the purge and
/// finds the item without content.
///
/// # Errors
/// Storage failures.
pub(super) fn lock_items(
    tx: &mut postgres::Transaction<'_>,
    copies: &[LateCopy<'_>],
) -> Result<(), AmError> {
    let all: BTreeSet<_> = copies.iter().flat_map(named).collect();
    if all.is_empty() {
        return Ok(());
    }
    let (items, banks): (Vec<&str>, Vec<&str>) = all.into_iter().unzip();
    tx.execute(
        "SELECT i.id FROM items i
         JOIN unnest($1::text[], $2::text[]) AS n (id, bank_id)
           ON i.id = n.id AND i.bank_id = n.bank_id
         ORDER BY i.id FOR SHARE OF i",
        &[&items, &banks],
    )
    .am("late copy item lock")?;
    Ok(())
}

/// Each item `copy` names, with each bank that can hold it.
fn named<'c>(copy: &'c LateCopy<'_>) -> impl Iterator<Item = (&'c str, &'c str)> {
    copy.items.iter().flat_map(|item| {
        copy.banks
            .iter()
            .map(move |bank| (item.as_str(), bank.as_str()))
    })
}

#[cfg(test)]
#[path = "late_copy_items_tests.rs"]
mod late_copy_items_tests;
