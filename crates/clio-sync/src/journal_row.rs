// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for building the durable sync journal row from
//! a mutation envelope: content sealing under the local node's DEKs (server
//! role) or verbatim client ciphertext, and no content at all for a change no
//! one can attribute.
//!
//! ## Owns
//! - `SyncJournalRow` construction from a wire mutation
//!
//! ## Does not own
//! - Apply semantics or the trust matrix (see `apply`)
//! - Persistence SQL (`clio-store` `SyncStore`)
//!
//! ## Boundary
//!
//! Changes to journal row shape should normally require changes here and in
//! `clio-store`'s sync persistence together.
//!
//! Keep this module focused on journal row construction.

use crate::apply::ApplyEngine;
use crate::clock::now_utc;
use crate::copy_owner::{keeps_no_content, opened_unowned};
use crate::protocol::{SyncContent, SyncMutation};
use clio_store::{CiphertextEnvelope, DekProvider, JournalAppendOutcome, SyncJournalRow};
use clio_types::{AmError, ErrorCode};

/// The journal row that relays `m`. `opened` is the same change as this node
/// read it, which is what names the row's owner when `m` is sealed.
///
/// # Errors
/// Storage failures, or a key store that cannot seal the content.
pub fn journal_row(
    engine: &ApplyEngine<'_>,
    opened: &SyncMutation,
    m: &SyncMutation,
) -> Result<SyncJournalRow, AmError> {
    let copy_owner = crate::copy_owner::copy_owner(engine.sync, &opened.bank, opened)?;
    let erased = keeps_no_content(engine.sync, &opened.bank, opened, copy_owner.as_ref())?;
    let content_sealed = match (&m.content, engine.kms) {
        _ if erased => Some(clio_store::ERASED_SYNC_PAYLOAD.to_owned()),
        (SyncContent::Plain(v), Some(kms)) => {
            let slot = clio_store::journal_seal_slot(kms, engine.sync, &m.bank, v)?;
            let bytes = serde_json::to_vec(v).expect("serialize journal content");
            let row_id = clio_store::composite_row_id(&[&m.bank, &m.sync_mutation_id]);
            Some(
                serde_json::to_string(&kms.encrypt("journal.content", &row_id, &slot, &bytes)?)
                    .expect("serialize envelope"),
            )
        }
        (SyncContent::Plain(_), None) => None,
        (SyncContent::Cipher(_), _) => {
            Some(serde_json::to_string(m).expect("serialize cipher journal row"))
        }
    };
    Ok(SyncJournalRow {
        seq: 0,
        sync_mutation_id: m.sync_mutation_id.clone(),
        bank_id: m.bank.clone(),
        entity_kind: m.entity_kind.clone(),
        entity_id: m.entity_id.clone(),
        op: m.op.clone(),
        transaction_time: m.transaction_time.clone(),
        device_id: m.device_id.clone(),
        content_hash: m.content_hash.clone(),
        content_sealed,
        client_encrypted: !erased && matches!(m.content, SyncContent::Cipher(_)),
        admission_receipt: m
            .admission_receipt
            .as_ref()
            .map(serde_json::Value::to_string),
        created_at: now_utc(),
        copy_owner,
    })
}

/// Journal `m`, which this node read as `opened`. The store decides in the transaction
/// that appends the row whether it keeps content.
///
/// # Errors
/// As [`journal_row`], and storage failures.
pub(crate) fn append_journal(
    engine: &ApplyEngine<'_>,
    opened: &SyncMutation,
    m: &SyncMutation,
) -> Result<JournalAppendOutcome, AmError> {
    let row = journal_row(engine, opened, m)?;
    if opened_unowned(opened, row.copy_owner.as_ref()) {
        engine.sync.journal_append_unnamed(&row)
    } else {
        engine.sync.journal_append(&row)
    }
}

/// Open one server-sealed journal row back into its logical content bytes.
///
/// The bytes are returned unparsed, so a reader can judge their value count
/// before it builds a tree. The sealed identity is `(bank_id,
/// sync_mutation_id)`, so a row of another mutation or bank fails
/// authentication.
pub(crate) fn open_journal_bytes(
    row: &SyncJournalRow,
    sealed: &str,
    kms: &dyn DekProvider,
) -> Result<Vec<u8>, AmError> {
    let envelope: CiphertextEnvelope = serde_json::from_str(sealed)
        .map_err(|e| AmError::new(ErrorCode::Internal, format!("bad sealed row: {e}")))?;
    let row_id = clio_store::composite_row_id(&[&row.bank_id, &row.sync_mutation_id]);
    kms.decrypt("journal.content", &row_id, &envelope)
}

#[cfg(test)]
#[path = "journal_row_tests.rs"]
mod journal_row_tests;
