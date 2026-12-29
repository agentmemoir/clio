// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync copies of a belief whose payload still
//! holds the `belief:<proposition>` name of its subject. The owner of such a copy
//! is the keyed form alone, so it does not tell an erasure of the text name whose
//! the copy is.
//!
//! ## Owns
//! - `settle_text_names`: blanking the copies of an erased text name, and marking
//!   the copies of the name an erasure is about to take
//!
//! ## Does not own
//! - The owner of a copy that records none (`copy_owner`)
//! - The mark, and the erasure that reads it (`clio-store`)
//!
//! ## Boundary
//!
//! Changes to how a text name reaches its stored copies should normally require
//! changes here. Changes to who owns a copy should not.
//!
//! Keep this module focused on copies that hold a text name.

use crate::copy_owner::{OWNER_BATCH, journal_content, opened_content};
use crate::crypto::SyncCipherKey;
use crate::protocol::SyncMutation;
use clio_store::{CopyOwner, CopySet, CopyTable, DekProvider, ERASED_SYNC_PAYLOAD, SyncStore};
use clio_types::AmError;
use serde_json::Value;

/// Read every stored copy that a `belief:` subject owns and that `keys` or `kms`
/// opens. A copy whose text name its bank erased is blanked. A copy that holds the
/// text name `erasing` gets the mark of that name, so the erasure that starts next
/// finds it. Every other copy stays as it is.
///
/// The journal goes first: a dead letter that holds a whole server-sealed row
/// follows that row.
///
/// # Errors
/// Storage failures.
pub(crate) fn settle_text_names(
    sync: &dyn SyncStore,
    keys: &[&SyncCipherKey],
    kms: Option<&dyn DekProvider>,
    erasing: Option<&str>,
) -> Result<(), AmError> {
    let set = CopySet::BeliefSubject;
    let mut after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let rows = sync.journal_copies(set, from, OWNER_BATCH, !keys.is_empty())?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        for row in rows {
            if let (Some(content), Some(owner)) =
                (journal_content(&row, keys, kms)?, row.copy_owner)
            {
                let copy = (CopyTable::Journal, &*row.bank_id, &*row.sync_mutation_id);
                settle(sync, copy, &row.bank_id, &content, owner, erasing)?;
            }
        }
    }
    after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let rows = sync.dead_letter_copies(set, from, OWNER_BATCH)?;
        let Some(last) = rows.last() else {
            return Ok(());
        };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        for row in rows {
            let copy = (CopyTable::DeadLetter, &*row.bank_id, &*row.sync_mutation_id);
            let (written_for, content) =
                if let Ok(m) = serde_json::from_str::<SyncMutation>(&row.envelope_json) {
                    let content = opened_content(&m, keys);
                    (m.bank, content)
                } else {
                    let journaled = sync.journal_get(copy.1, copy.2)?;
                    if journaled.as_ref().is_some_and(|journaled| {
                        journaled.content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD)
                    }) {
                        sync.settle_belief_copy(copy.0, copy.1, copy.2, None)?;
                    }
                    let content = match journaled {
                        Some(row) => journal_content(&row, keys, kms)?,
                        None => None,
                    };
                    (row.bank_id.clone(), content)
                };
            if let (Some(content), Some(owner)) = (content, row.copy_owner) {
                settle(sync, copy, &written_for, &content, owner, erasing)?;
            }
        }
    }
}

/// Settle one copy (its table, bank, and mutation id) by the text name its opened
/// `content` holds. An erasure in the bank that keeps it or in the bank its change
/// was `written_for` counts.
fn settle(
    sync: &dyn SyncStore,
    (table, bank_id, id): (CopyTable, &str, &str),
    written_for: &str,
    content: &Value,
    owner: CopyOwner,
    erasing: Option<&str>,
) -> Result<(), AmError> {
    let Some(text) = clio_store::generated_text_subject(content) else {
        return Ok(());
    };
    // The open that drops the beliefs of an erased text name leaves only the keyed
    // name refused.
    for name in std::iter::once(text).chain(owner.subjects.iter().map(String::as_str)) {
        if sync.subject_is_shredded(bank_id, name)?
            || (written_for != bank_id && sync.subject_is_shredded(written_for, name)?)
        {
            return sync.settle_belief_copy(table, bank_id, id, None);
        }
    }
    if erasing == Some(text) {
        let owner = CopyOwner {
            text_name: Some(text.to_owned()),
            ..owner
        };
        sync.settle_belief_copy(table, bank_id, id, Some(&owner))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "copy_text_name_tests.rs"]
pub(crate) mod copy_text_name_tests;
