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
//! - Which opened change no one can attribute any more, so it keeps no content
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
    CopyOwner, CopySet, CopyTable, DekProvider, ERASED_SYNC_PAYLOAD, OwnedCopy, SyncJournalRow,
    SyncStore, owner_unknown,
};
use clio_types::AmError;
use serde_json::Value;

/// How many stored copies one pass reads and records in one transaction.
pub(crate) const OWNER_BATCH: usize = 200;

/// Whether a copy of `change` in `bank_id`, for which this node found `owner`,
/// must keep no content: no one can attribute it any more, or it holds the erased
/// name of a belief. A node that cannot open the change does not decide that.
///
/// # Errors
/// Storage failures.
pub(crate) fn keeps_no_content(
    sync: &dyn SyncStore,
    bank_id: &str,
    change: &SyncMutation,
    owner: Option<&CopyOwner>,
) -> Result<bool, AmError> {
    let SyncContent::Plain(content) = &change.content else {
        return Ok(false);
    };
    let kind = &change.entity_kind;
    Ok(opened_keeps_none(sync, bank_id, kind, content, owner)?
        || (bank_id != change.bank && erased_text_name(sync, &change.bank, content)?))
}

/// [`keeps_no_content`] for a refused `change`, which no later apply can give an
/// owner. It also takes a change of a record that belongs to a subject and does not
/// say to which one: every erasure of its bank blanks such a dead letter
/// ([`owner_unknown`]), so one that arrives after an erasure keeps no content. The
/// opened change and `envelope_json`, the form the row stores, are both judged: a later
/// erasure or backup reads the stored form alone. A graph link stays, because the items
/// it names can still arrive.
///
/// The check is store-wide on purpose: an erasure of any subject in any bank counts,
/// not only one that covers `bank_id`. The store makes the same check in the
/// transaction that writes the row or its owner.
///
/// # Errors
/// Storage failures.
pub(crate) fn unattributable_refusal(
    sync: &dyn SyncStore,
    bank_id: &str,
    change: &SyncMutation,
    owner: Option<&CopyOwner>,
    envelope_json: &str,
) -> Result<bool, AmError> {
    if keeps_no_content(sync, bank_id, change, owner)? {
        return Ok(true);
    }
    let names_no_one = matches!(change.content, SyncContent::Plain(_))
        && change.entity_kind != ENTITY_KIND_ASSOC
        && owner.is_some()
        && (owner_unknown(owner, envelope_json)
            || owner_unknown(
                owner,
                &serde_json::to_string(change).expect("serialize a change"),
            ));
    Ok(names_no_one && sync.records_erasure()?)
}

/// The rule of [`keeps_no_content`] for the opened `content` of a change. A
/// triple close whose sender named no subject and that found no owner keeps none
/// in a store that records an erasure: the erasure may be what removed the triple.
fn opened_keeps_none(
    sync: &dyn SyncStore,
    bank_id: &str,
    kind: &str,
    content: &Value,
    owner: Option<&CopyOwner>,
) -> Result<bool, AmError> {
    Ok((unowned_triple(kind, owner) && sync.records_erasure()?)
        || erased_text_name(sync, bank_id, content)?)
}

/// Whether this node opened `change` and found no owner for a kind that has one.
pub(crate) fn opened_unowned(change: &SyncMutation, owner: Option<&CopyOwner>) -> bool {
    matches!(change.content, SyncContent::Plain(_)) && unowned_triple(&change.entity_kind, owner)
}

fn unowned_triple(kind: &str, owner: Option<&CopyOwner>) -> bool {
    owner.is_none() && kind == ENTITY_KIND_TRIPLE
}

/// Whether a belief payload names a `belief:<proposition>` subject that
/// `bank_id` erased. The owner of the copy is the keyed form alone, because the
/// text form would put the proposition beside it.
fn erased_text_name(sync: &dyn SyncStore, bank_id: &str, content: &Value) -> Result<bool, AmError> {
    clio_store::generated_text_subject(content)
        .map_or(Ok(false), |text| sync.subject_is_shredded(bank_id, text))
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
            let mut carriers = Vec::new();
            for bank in banks {
                carriers.extend(sync.triple_carriers(
                    bank,
                    &text(content, "subject").unwrap_or_default(),
                    &text(content, "predicate").unwrap_or_default(),
                    text(content, "object").as_deref(),
                )?);
            }
            if carriers.is_empty() {
                return Ok(None);
            }
            carriers
        }
        _ => return Ok(None),
    };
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
    }))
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

/// Whether a stored copy of `set` is sealed under a sync key. A
/// persona change belongs to no subject, so no key gives it an owner.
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
            serde_json::from_str::<SyncMutation>(&row.envelope_json).is_ok_and(|m| {
                m.entity_kind != ENTITY_KIND_PERSONA && matches!(m.content, SyncContent::Cipher(_))
            })
        }) {
            return Ok(true);
        }
        let Some(last) = rows.last() else {
            return Ok(false);
        };
        after = (last.bank_id.clone(), last.sync_mutation_id.clone());
    }
}

/// Record the owner of every stored copy that names none and that `keys` or
/// `kms` opens. A copy whose subject was erased meanwhile is blanked, and so is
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
        for row in &rows {
            if let Some(content) = journal_content(row, keys, kms) {
                let owner = content_owner(
                    sync,
                    &[&row.bank_id],
                    &row.entity_kind,
                    &row.entity_id,
                    &content,
                )?;
                let owned_by = owner.as_ref();
                if opened_keeps_none(sync, &row.bank_id, &row.entity_kind, &content, owned_by)? {
                    sync.blank_unowned_copy(
                        CopyTable::Journal,
                        &row.bank_id,
                        &row.sync_mutation_id,
                    )?;
                }
                found.extend(owned(&row.bank_id, &row.sync_mutation_id, owner));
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
        for row in &rows {
            let letter = serde_json::from_str::<SyncMutation>(&row.envelope_json);
            let (owner, blank) = if let Ok(mut m) = letter {
                match opened_content(&m, keys) {
                    Some(content) => {
                        m.content = SyncContent::Plain(content);
                        let owner = copy_owner(sync, &row.bank_id, &m)?;
                        let blank = unattributable_refusal(
                            sync,
                            &row.bank_id,
                            &m,
                            owner.as_ref(),
                            &row.envelope_json,
                        )?;
                        (owner, blank)
                    }
                    None => (None, false),
                }
            } else {
                // It holds the whole journal row, so it keeps no content once
                // that row keeps none.
                let journaled = sync.journal_get(&row.bank_id, &row.sync_mutation_id)?;
                let emptied = journaled.as_ref().is_some_and(|journaled| {
                    journaled.content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD)
                });
                (
                    journaled.and_then(|journaled| journaled.copy_owner),
                    emptied,
                )
            };
            if blank {
                let id = &row.sync_mutation_id;
                sync.blank_unowned_copy(CopyTable::DeadLetter, &row.bank_id, id)?;
            }
            found.extend(owned(&row.bank_id, &row.sync_mutation_id, owner));
        }
        sync.record_copy_owners(CopyTable::DeadLetter, &found)?;
    }
    if sync.records_erasure()? {
        settle_text_names(sync, keys, kms, None)?;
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
pub(crate) fn journal_content(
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
#[path = "copy_owner_released_tests.rs"]
mod copy_owner_released_tests;

#[cfg(test)]
#[path = "copy_owner_tests.rs"]
pub(crate) mod copy_owner_tests;

#[cfg(test)]
#[path = "copy_owner_unnamed_tests.rs"]
mod copy_owner_unnamed_tests;
