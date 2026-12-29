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
//! - Which opened change no one can attribute any more
//! - `record_owners_before_erasure`: the same with every key this node holds,
//!   read only when a copy needs one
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

use crate::copy_text_name::settle_text_names;
use crate::crypto::SyncCipherKey;
use crate::denial_guard::sealed_content;
use crate::journal_row::open_journal_bytes;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM,
    ENTITY_KIND_PERSONA, ENTITY_KIND_TASK, ENTITY_KIND_TRIPLE, SyncContent, SyncMutation,
};
use clio_store::{
    CiphertextEnvelope, CopyOwner, CopySet, CopyTable, DekProvider, ERASED_SYNC_PAYLOAD, OwnedCopy,
    SyncJournalRow, SyncStore, is_unreadable_content, named_items, owner_unknown,
};
use clio_types::AmError;
use serde_json::Value;

/// How many stored copies one pass reads and records in one transaction.
pub(crate) const OWNER_BATCH: usize = 200;

/// Whether this node opened `change`, found `owner` for it, and still cannot say whose
/// content it is: a triple close without an owner, or a record that belongs to a subject
/// and does not name it. No later apply can give a refused change an owner. A graph link
/// does not count, because the items it names can still arrive.
///
/// The store decides over such a copy in the transaction that writes it, and judges the
/// stored form of the change by itself.
pub(crate) fn opened_unnamed(change: &SyncMutation, owner: Option<&CopyOwner>) -> bool {
    opened_unowned(change, owner)
        || (matches!(change.content, SyncContent::Plain(_))
            && change.entity_kind != ENTITY_KIND_ASSOC
            && owner.is_some()
            && owner_unknown(
                owner,
                &serde_json::to_string(change).expect("serialize a change"),
            ))
}

/// Whether this node opened `change` and found no owner for a kind that has one.
pub(crate) fn opened_unowned(change: &SyncMutation, owner: Option<&CopyOwner>) -> bool {
    matches!(change.content, SyncContent::Plain(_)) && unowned_triple(&change.entity_kind, owner)
}

fn unowned_triple(kind: &str, owner: Option<&CopyOwner>) -> bool {
    owner.is_none() && kind == ENTITY_KIND_TRIPLE
}

/// Who one change belongs to when `bank_id` keeps the copy, or `None` when this
/// node cannot tell: the payload is sealed, its kind has no owner, or it is a triple change whose
/// sender named no subject and that matches no triple here.
///
/// # Errors
/// Storage failures.
pub(crate) fn copy_owner(
    sync: &dyn SyncStore,
    bank_id: &str,
    m: &SyncMutation,
) -> Result<Option<CopyOwner>, AmError> {
    match &m.content {
        SyncContent::Plain(content) => change_owner(sync, bank_id, m, content),
        SyncContent::Cipher(_) => Ok(None),
    }
}

/// [`copy_owner`] for the opened payload of `m`. A change refused for its bank is
/// kept by another one, and the records it names can be in either.
fn change_owner(
    sync: &dyn SyncStore,
    bank_id: &str,
    m: &SyncMutation,
    content: &Value,
) -> Result<Option<CopyOwner>, AmError> {
    let banks = [bank_id, m.bank.as_str()];
    let banks = &banks[usize::from(bank_id == m.bank)..];
    content_owner(sync, banks, &m.entity_kind, &m.entity_id, content)
}

/// The owner of one opened payload whose records are in `banks`.
fn content_owner(
    sync: &dyn SyncStore,
    banks: &[&str],
    kind: &str,
    entity_id: &str,
    content: &Value,
) -> Result<Option<CopyOwner>, AmError> {
    let text = |value: &Value, key: &str| value.get(key)?.as_str().map(str::to_owned);
    let mut items = match kind {
        ENTITY_KIND_ITEM | ENTITY_KIND_TASK | ENTITY_KIND_FAILURE | ENTITY_KIND_ASSOC => {
            named_items(kind, entity_id, content)
        }
        // An entry belongs to its bank, and apply ignores every other field. A sender can
        // name a subject there, so a copy that names one belongs to that subject too.
        ENTITY_KIND_BELIEF | ENTITY_KIND_PERSONA => Vec::new(),
        ENTITY_KIND_TRIPLE => {
            let mut carriers = Vec::new();
            for bank in banks {
                carriers.extend(sync.triple_carriers(
                    bank,
                    &text(content, "subject").unwrap_or_default(),
                    &text(content, "predicate").unwrap_or_default(),
                    text(content, "object").as_deref(),
                )?);
            }
            // The field is there, so the sender said whose triple it is, or that it is no
            // one's. Only a carrier of that subject holds the same content.
            if let Some(named) = content.get("subject_id") {
                let mut same = Vec::new();
                for carrier in carriers {
                    let mut subjects = Vec::new();
                    for bank in banks {
                        subjects.extend(sync.item_subjects(bank, std::slice::from_ref(&carrier))?);
                    }
                    if subjects.first().map(String::as_str) == named.as_str() {
                        same.push(carrier);
                    }
                }
                same
            } else if carriers.is_empty() {
                return Ok(None);
            } else {
                carriers
            }
        }
        _ => return Ok(None),
    };
    items.dedup();
    let mut subjects = Vec::new();
    for bank in banks {
        subjects.extend(sync.item_subjects(bank, &items)?);
    }
    subjects.extend(clio_store::journal_subject(content));
    subjects.sort_unstable();
    subjects.dedup();
    let text_name = clio_store::generated_text_subject(content).map(str::to_owned);
    Ok(Some(CopyOwner {
        subjects,
        items,
        text_name,
        partial: false,
    }))
}

/// The owner `found` for a copy together with the one it records. What it records stays,
/// because the records an owner is found from can be gone.
fn with_recorded(recorded: Option<CopyOwner>, found: Option<CopyOwner>) -> Option<CopyOwner> {
    let Some(recorded) = recorded else {
        return found;
    };
    let mut owner = found.unwrap_or_default();
    owner.subjects.extend(recorded.subjects);
    owner.subjects.sort_unstable();
    owner.subjects.dedup();
    for item in recorded.items {
        if !owner.items.contains(&item) {
            owner.items.push(item);
        }
    }
    Some(owner)
}

/// [`record_copy_owners`] with everything this node holds, for the start of an
/// erasure of `subject_id`: its purge finds a sealed copy by the recorded owner
/// alone. A copy that holds the text name `subject_id` of a belief gets the mark of
/// that name. `keys` reads the sync keys, the newest and every earlier one, and
/// runs only while a copy sealed under one of them needs it.
///
/// # Errors
/// Storage failures, or what `keys` returns. The erasure must not start then: it
/// would leave readable copies behind and report itself complete.
pub fn record_owners_before_erasure(
    sync: &dyn SyncStore,
    kms: &dyn DekProvider,
    subject_id: &str,
    keys: impl FnOnce() -> Result<Vec<SyncCipherKey>, AmError>,
) -> Result<(), AmError> {
    let text_name = subject_id.starts_with("belief:");
    record_copy_owners(sync, &[], Some(kms))?;
    let keys = if sealed_copy(sync, CopySet::NoOwner)?
        || (text_name && sealed_copy(sync, CopySet::BeliefSubject)?)
    {
        keys()?
    } else {
        Vec::new()
    };
    let keys: Vec<_> = keys.iter().collect();
    if !keys.is_empty() {
        record_copy_owners(sync, &keys, Some(kms))?;
    }
    if text_name {
        settle_text_names(sync, &keys, Some(kms), Some(subject_id))?;
    }
    Ok(())
}

/// Whether a stored copy of `set` is sealed under a sync key.
fn sealed_copy(sync: &dyn SyncStore, set: CopySet) -> Result<bool, AmError> {
    let mut after = (String::new(), String::new());
    loop {
        let rows = sync.journal_copies(set, (&after.0, &after.1), OWNER_BATCH, true)?;
        if rows.iter().any(|row| row.client_encrypted) {
            return Ok(true);
        }
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
    }
    after = (String::new(), String::new());
    loop {
        let rows = sync.dead_letter_copies(set, (&after.0, &after.1), OWNER_BATCH)?;
        if rows.iter().any(|row| {
            serde_json::from_str::<SyncMutation>(&row.envelope_json)
                .is_ok_and(|m| matches!(m.content, SyncContent::Cipher(_)))
        }) {
            return Ok(true);
        }
        let Some(last) = rows.last() else {
            return Ok(false);
        };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
    }
}

/// Record the owner of every stored copy that names none, or only a part of it, and
/// that `keys` or `kms` opens. A copy whose subject was erased meanwhile is blanked, and so is
/// one that no one can attribute any more. A copy neither opens is left as it is,
/// for a node that can. In a store that records an erasure, a copy that holds an
/// erased text name of its belief is blanked too, whatever owner it records.
///
/// The journal goes first: a dead letter that holds a whole server-sealed row
/// takes the owner its journal row has, and is blanked once that row is.
///
/// # Errors
/// Storage failures.
pub(crate) fn record_copy_owners(
    sync: &dyn SyncStore,
    keys: &[&SyncCipherKey],
    kms: Option<&dyn DekProvider>,
) -> Result<(), AmError> {
    let set = CopySet::NoOwner;
    let mut after = (String::new(), String::new());
    loop {
        let from = (after.0.as_str(), after.1.as_str());
        let rows = sync.journal_copies(set, from, OWNER_BATCH, !keys.is_empty())?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let mut found = Vec::new();
        for row in rows {
            if let Some(content) = journal_content(&row, keys, kms)? {
                let owner = content_owner(
                    sync,
                    &[&row.bank_id],
                    &row.entity_kind,
                    &row.entity_id,
                    &content,
                )?;
                let owner = with_recorded(row.copy_owner, owner);
                if unowned_triple(&row.entity_kind, owner.as_ref()) && sync.records_erasure()? {
                    let id = &row.sync_mutation_id;
                    sync.blank_unowned_copy(CopyTable::Journal, &row.bank_id, id)?;
                }
                found.extend(
                    owner.map(|owner| OwnedCopy::new(&row.bank_id, &row.sync_mutation_id, owner)),
                );
            }
        }
        sync.record_copy_owners(CopyTable::Journal, &found)?;
    }
    after = (String::new(), String::new());
    loop {
        let rows = sync.dead_letter_copies(set, (&after.0, &after.1), OWNER_BATCH)?;
        let Some(last) = rows.last() else { break };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
        let mut found = Vec::new();
        for row in rows {
            let letter = serde_json::from_str::<SyncMutation>(&row.envelope_json);
            let (owner, unnamed, emptied) = if let Ok(mut m) = letter {
                let Some(content) = opened_content(&m, keys) else {
                    continue;
                };
                m.content = SyncContent::Plain(content);
                let owner = with_recorded(row.copy_owner, copy_owner(sync, &row.bank_id, &m)?);
                let unnamed = opened_unnamed(&m, owner.as_ref());
                (owner, unnamed, false)
            } else {
                // It holds the whole journal row, so it keeps no content once
                // that row keeps none.
                let journaled = sync.journal_get(&row.bank_id, &row.sync_mutation_id)?;
                let emptied = journaled.as_ref().is_some_and(|journaled| {
                    journaled.content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD)
                });
                let found = journaled.and_then(|journaled| journaled.copy_owner);
                let owner = with_recorded(row.copy_owner, found);
                (owner, false, emptied)
            };
            let id = &row.sync_mutation_id;
            if let Some(owner) = owner {
                found.push(OwnedCopy {
                    unnamed,
                    ..OwnedCopy::new(&row.bank_id, id, owner)
                });
            } else if emptied || (unnamed && sync.records_erasure()?) {
                sync.blank_unowned_copy(CopyTable::DeadLetter, &row.bank_id, id)?;
            }
        }
        sync.record_copy_owners(CopyTable::DeadLetter, &found)?;
    }
    if sync.records_erasure()? {
        settle_text_names(sync, keys, kms, None)?;
    }
    Ok(())
}

/// The payload of one journal row, or `None` when this node does not open it.
///
/// # Errors
/// A key store that cannot be read. A row that is damaged, erased, or sealed under a
/// key this node does not hold is not an error.
pub(crate) fn journal_content(
    row: &SyncJournalRow,
    keys: &[&SyncCipherKey],
    kms: Option<&dyn DekProvider>,
) -> Result<Option<Value>, AmError> {
    let Some(sealed) = row.content_sealed.as_deref() else {
        return Ok(None);
    };
    if row.client_encrypted {
        let change = serde_json::from_str(sealed).ok();
        return Ok(change.and_then(|m| opened_content(&m, keys)));
    }
    let Some(kms) = kms else {
        return Ok(None);
    };
    if CiphertextEnvelope::from_storage_string(sealed).is_err() {
        return Ok(None);
    }
    match open_journal_bytes(row, sealed, kms) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(err) if is_unreadable_content(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

/// The payload of one change as this node reads it.
pub(crate) fn opened_content(m: &SyncMutation, keys: &[&SyncCipherKey]) -> Option<Value> {
    match &m.content {
        SyncContent::Plain(content) => Some(content.clone()),
        SyncContent::Cipher(cipher) => keys
            .iter()
            .filter(|key| cipher.key_id.as_ref().is_none_or(|id| *id == key.key_id()))
            .find_map(|key| sealed_content(key, m)),
    }
}

#[cfg(test)]
#[path = "copy_owner_close_tests.rs"]
mod copy_owner_close_tests;

#[cfg(test)]
#[path = "copy_owner_erase_tests.rs"]
pub(crate) mod copy_owner_erase_tests;

#[cfg(test)]
#[path = "copy_owner_key_read_tests.rs"]
mod copy_owner_key_read_tests;

#[cfg(test)]
#[path = "copy_owner_persona_tests.rs"]
mod copy_owner_persona_tests;

#[cfg(test)]
#[path = "copy_owner_released_tests.rs"]
mod copy_owner_released_tests;

#[cfg(test)]
#[path = "copy_owner_tests.rs"]
pub(crate) mod copy_owner_tests;

#[cfg(test)]
#[path = "copy_owner_unnamed_tests.rs"]
mod copy_owner_unnamed_tests;
