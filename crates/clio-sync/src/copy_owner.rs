// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the owner of a sync copy out of the
//! change it holds: who a change belongs to when this node stores it, and the
//! owner of the copies stored before one was recorded.
//!
//! ## Owns
//! - `copy_owner`: the owner of one opened change, per entity kind
//! - `record_copy_owners`: opening the stored copies that name no owner and
//!   recording it
//!
//! ## Does not own
//! - The owner column and which copies an erasure blanks (`clio-store`)
//! - Building the journal row or the dead letter (`journal_row`,
//!   `apply_dead_letter`)
//!
//! ## Boundary
//!
//! Changes to which part of a payload names its owner should normally require
//! changes here. Changes to what an erasure does with the owner should not.
//!
//! Keep this module focused on resolving the owner of a sync copy.

use crate::crypto::SyncCipherKey;
use crate::denial_guard::sealed_content;
use crate::journal_row::open_journal_bytes;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK,
    ENTITY_KIND_TRIPLE, SyncContent, SyncMutation,
};
use clio_store::{CopyOwner, CopyTable, DekProvider, OwnedCopy, SyncJournalRow, SyncStore};
use clio_types::AmError;
use serde_json::Value;

/// How many stored copies one pass reads and records in one transaction.
const OWNER_BATCH: usize = 200;

/// Who one change belongs to, or `None` when this node cannot tell: the
/// payload is sealed, its kind has no owner, or it is a triple change whose
/// sender named no subject and that matches no triple here.
///
/// # Errors
/// Storage failures.
pub(crate) fn copy_owner(
    sync: &dyn SyncStore,
    m: &SyncMutation,
) -> Result<Option<CopyOwner>, AmError> {
    match &m.content {
        SyncContent::Plain(content) => {
            content_owner(sync, &m.bank, &m.entity_kind, &m.entity_id, content)
        }
        SyncContent::Cipher(_) => Ok(None),
    }
}

/// [`copy_owner`] for an opened payload.
fn content_owner(
    sync: &dyn SyncStore,
    bank: &str,
    kind: &str,
    entity_id: &str,
    content: &Value,
) -> Result<Option<CopyOwner>, AmError> {
    let text = |value: &Value, key: &str| value.get(key)?.as_str().map(str::to_owned);
    let items: Vec<String> = match kind {
        ENTITY_KIND_ITEM => vec![entity_id.to_owned()],
        ENTITY_KIND_BELIEF => Vec::new(),
        ENTITY_KIND_TASK | ENTITY_KIND_FAILURE => content
            .get("item")
            .and_then(|item| text(item, "id"))
            .into_iter()
            .collect(),
        ENTITY_KIND_ASSOC => ["source_id", "target_id"]
            .into_iter()
            .filter_map(|end| text(content, end))
            .collect(),
        // The field is there, so the sender said whose triple it is, or that
        // it is no one's.
        ENTITY_KIND_TRIPLE if content.get("subject_id").is_some() => Vec::new(),
        ENTITY_KIND_TRIPLE => {
            let carriers = sync.triple_carriers(
                bank,
                &text(content, "subject").unwrap_or_default(),
                &text(content, "predicate").unwrap_or_default(),
                text(content, "object").as_deref(),
            )?;
            if carriers.is_empty() {
                return Ok(None);
            }
            carriers
        }
        _ => return Ok(None),
    };
    let mut subjects = sync.item_subjects(bank, &items)?;
    subjects.extend(clio_store::journal_subject(content).filter(|s| !subjects.contains(s)));
    Ok(Some(CopyOwner { subjects, items }))
}

/// Record the owner of every stored copy that names none and that `keys` or
/// `kms` opens. A copy whose subject was erased meanwhile is blanked. A copy
/// neither opens is left as it is, for a node that can.
///
/// The journal goes first: a dead letter that holds a whole server-sealed row
/// takes the owner its journal row has.
///
/// # Errors
/// Storage failures.
pub(crate) fn record_copy_owners(
    sync: &dyn SyncStore,
    keys: &[&SyncCipherKey],
    kms: Option<&dyn DekProvider>,
) -> Result<(), AmError> {
    let mut after = (String::new(), String::new());
    loop {
        let rows =
            sync.unowned_journal_rows((&after.0, &after.1), OWNER_BATCH, !keys.is_empty())?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let mut found = Vec::new();
        for row in &rows {
            if let Some(content) = journal_content(row, keys, kms) {
                let owner = content_owner(
                    sync,
                    &row.bank_id,
                    &row.entity_kind,
                    &row.entity_id,
                    &content,
                )?;
                found.extend(owned(&row.bank_id, &row.sync_mutation_id, owner));
            }
        }
        sync.record_copy_owners(CopyTable::Journal, &found)?;
    }
    after = (String::new(), String::new());
    loop {
        let rows = sync.unowned_dead_letters((&after.0, &after.1), OWNER_BATCH)?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let mut found = Vec::new();
        for row in &rows {
            let owner = if let Ok(m) = serde_json::from_str::<SyncMutation>(&row.envelope_json) {
                match opened_content(&m, keys) {
                    Some(content) => {
                        content_owner(sync, &m.bank, &m.entity_kind, &m.entity_id, &content)?
                    }
                    None => None,
                }
            } else {
                sync.journal_get(&row.bank_id, &row.sync_mutation_id)?
                    .and_then(|journaled| journaled.copy_owner)
            };
            found.extend(owned(&row.bank_id, &row.sync_mutation_id, owner));
        }
        sync.record_copy_owners(CopyTable::DeadLetter, &found)?;
    }
    Ok(())
}

fn owned(bank_id: &str, sync_mutation_id: &str, owner: Option<CopyOwner>) -> Option<OwnedCopy> {
    Some(OwnedCopy {
        bank_id: bank_id.to_owned(),
        sync_mutation_id: sync_mutation_id.to_owned(),
        owner: owner?,
    })
}

/// The payload of one journal row, or `None` when this node does not open it.
fn journal_content(
    row: &SyncJournalRow,
    keys: &[&SyncCipherKey],
    kms: Option<&dyn DekProvider>,
) -> Option<Value> {
    let sealed = row.content_sealed.as_deref()?;
    if row.client_encrypted {
        return opened_content(&serde_json::from_str(sealed).ok()?, keys);
    }
    serde_json::from_slice(&open_journal_bytes(row, sealed, kms?).ok()?).ok()
}

/// The payload of one change as this node reads it.
fn opened_content(m: &SyncMutation, keys: &[&SyncCipherKey]) -> Option<Value> {
    match &m.content {
        SyncContent::Plain(content) => Some(content.clone()),
        SyncContent::Cipher(cipher) => keys
            .iter()
            .filter(|key| cipher.key_id.as_ref().is_none_or(|id| *id == key.key_id()))
            .find_map(|key| sealed_content(key, m)),
    }
}

#[cfg(test)]
#[path = "copy_owner_erase_tests.rs"]
mod copy_owner_erase_tests;

#[cfg(test)]
#[path = "copy_owner_tests.rs"]
mod copy_owner_tests;
