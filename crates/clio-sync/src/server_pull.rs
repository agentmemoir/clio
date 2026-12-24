// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync server's pull route: decoding the
//! request cursor, refusing a bank a recorded denial covers, reading one
//! bounded journal page, converting journal rows into wire mutations, and
//! writing the page response.
//!
//! ## Owns
//! - Pull page assembly: the row cap (`PULL_PAGE_LIMIT`), the serialized
//!   byte budget (`PULL_RESPONSE_BYTE_BUDGET`) and the value budget
//!   (`MAX_PUSH_VALUES`), plus `has_more` and the resume cursor, both derived
//!   from the rows actually assembled
//! - Withholding a journal row past the value bound: it is not served, its
//!   record is an open dead letter on this server, and the cursor moves past it
//! - Journal row to wire mutation conversion, including client-encrypted rows
//!   and rows sealed by this node's KMS, with the value bound judged on the
//!   stored or opened bytes before any parse
//! - The byte budget the journal read stops at (`PULL_RESPONSE_BYTE_BUDGET`)
//! - The pull refusal status mapping: a bank a recorded denial covers answers
//!   `403`, and an unreadable authority answers `500`
//!
//! ## Does not own
//! - Credential resolution and bank authorization (`credential`, `server`)
//! - Denial semantics and the guards over them (`denial`, `denial_guard`)
//! - Cursor format (`protocol`)
//! - Request framing, read bounds, and the response write (`http`,
//!   `server_conn`)
//!
//! ## Boundary
//!
//! Changes to what one pull page contains should normally require changes
//! here. Changes to route dispatch, connection lifecycle, or another route's
//! refusal mapping should not.
//!
//! Keep this module focused on the pull route.

use super::server_push_decode::MAX_PUSH_VALUES;

/// Dead-letter reason on the serving store: the journal row holds more JSON
/// values than one push body may carry, so the pull page withholds it. The row
/// stays in the journal; the cursor moves past it.
pub(crate) const REASON_OVER_VALUE_BOUND: &str = "over_value_bound";
use crate::credential::AuthOutcome;
use crate::protocol::{
    PullRequest, PullResponse, SyncContent, SyncMutation, decode_cursor, encode_cursor,
};
use crate::server::{ServeOptions, bank_authorized};
use crate::server_conn::{write_json, write_status_error};
use crate::tls::Conn;
use clio_store::{DeadLetterStatus, DekProvider, SyncDeadLetterRow, SyncJournalRow, SyncStore};
use clio_types::{AmError, ErrorCode, json_value_bound};

/// The status a pull refusal answers with: a bank a recorded denial covers is a
/// `403`; an unreadable authority is the server's own failure (`500`).
fn pull_refusal_status(err: &AmError) -> u16 {
    if err.code == ErrorCode::ErasedSubject {
        403
    } else {
        500
    }
}

pub(crate) fn handle_pull(
    options: &ServeOptions,
    stream: Conn,
    body: &str,
    auth: &AuthOutcome,
) -> Result<(), AmError> {
    // The parse error stays off the wire: it names this server's own types.
    let Ok(request) = serde_json::from_str::<PullRequest>(body) else {
        return write_status_error(
            stream,
            400,
            &AmError::new(ErrorCode::InvalidArgument, "bad pull body"),
        );
    };
    if !bank_authorized(options, auth, &request.bank) {
        return write_status_error(
            stream,
            403,
            &AmError::new(ErrorCode::Forbidden, "bank not authorized"),
        );
    }
    let since = if request.cursor.is_empty() {
        0
    } else {
        match decode_cursor(&request.cursor, &request.bank) {
            Ok(seq) => seq,
            Err(err) => return write_status_error(stream, 400, &err),
        }
    };
    let limit = request.limit.clamp(1, crate::PULL_PAGE_LIMIT);
    // The bank guard: a bank a recorded denial covers is refused whole, and an
    // unreadable authority refuses the pull instead of serving it. A journal
    // row carries no readable subject, so a covered bank cannot be resolved
    // row by row; unrelated banks still serve normally.
    //
    // The check and the read happen under the same per-bank lock the push
    // route holds, so a denial for this bank cannot be recorded between them
    // and still answered with pre-denial rows: while the lock is held the
    // denial is either already recorded (the check refuses) or lands after the
    // read (the page is ordered before it). The read is re-checked under the
    // same lock because a carrier pushed under another bank may cover this one
    // and record its marker without ever taking this bank's lock.
    let rows = {
        let bank_lock = options.bank_locks.for_bank(&request.bank);
        let _bank_guard = bank_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(err) =
            crate::denial_guard::pull_refusal(options.denial.as_deref(), &request.bank)
        {
            return write_status_error(stream, pull_refusal_status(&err), &err);
        }
        let rows = read_page(options.sync.as_ref(), &request.bank, since, limit)?;
        if let Err(err) =
            crate::denial_guard::pull_refusal(options.denial.as_deref(), &request.bank)
        {
            return write_status_error(stream, pull_refusal_status(&err), &err);
        }
        rows
    };
    let page = assemble_page(options.sync.as_ref(), options.kms.as_ref(), &rows, since)?;
    // More rows remain when the budget held some back, or when the read stopped
    // at the row cap or at the byte budget and the store may hold rows past it.
    let read_bytes = rows
        .iter()
        .fold(0usize, |sum, row| sum.saturating_add(row.stored_bytes()));
    let has_more = page.consumed < rows.len()
        || rows.len() >= limit
        || read_bytes >= crate::PULL_RESPONSE_BYTE_BUDGET;
    let next_cursor = encode_cursor(&request.bank, page.last_seq);
    write_json(
        stream,
        200,
        &serde_json::to_value(PullResponse {
            mutations: page.mutations,
            next_cursor,
            has_more,
        })
        .expect("serialize pull response"),
    )
}

/// One pull page's journal read: at most `limit` rows, stopped after the row
/// whose stored payload brings the read to `PULL_RESPONSE_BYTE_BUDGET`. The
/// read holds at most that budget plus one row, however large the rows are.
fn read_page(
    sync: &dyn SyncStore,
    bank: &str,
    since: i64,
    limit: usize,
) -> Result<Vec<SyncJournalRow>, AmError> {
    sync.journal_page_since(bank, since, limit, crate::PULL_RESPONSE_BYTE_BUDGET)
}

/// One assembled pull page: the wire mutations it serves, the sequence of the
/// last row it moved past, and how many rows of the read it consumed.
struct Page {
    mutations: Vec<SyncMutation>,
    last_seq: i64,
    consumed: usize,
}

/// Assemble one pull page from a journal read, in commit order.
///
/// Rows are held against a byte budget and a value budget, always keeping the
/// first served row so a client makes progress. A row that holds more JSON
/// values than one push body may carry (`MAX_PUSH_VALUES`) is withheld, not
/// served: its record is written as an open dead letter on this server, the
/// operator sees it there, and the cursor moves past it. No row is deleted.
/// The value budget keeps every page within the bound a client judges a
/// response by.
fn assemble_page(
    sync: &dyn SyncStore,
    kms: &dyn DekProvider,
    rows: &[SyncJournalRow],
    since: i64,
) -> Result<Page, AmError> {
    let mut page = Page {
        mutations: Vec::new(),
        last_seq: since,
        consumed: 0,
    };
    let mut bytes = 0usize;
    let mut values = 0usize;
    for row in rows {
        // A compliance erasure replaced this row's payload with the erased
        // marker. It is not served: as content it would read as a plaintext
        // row, which a cipher-configured client refuses as a downgrade and
        // stops on. The cursor still moves past it.
        if row.content_sealed.as_deref() == Some(clio_store::ERASED_SYNC_PAYLOAD) {
            page.last_seq = row.seq;
            page.consumed += 1;
            continue;
        }
        let read = match journal_row_to_mutation(kms, row) {
            // The key went after this row was read, or before it was stored:
            // the erasure never saw the row, so it is blanked here.
            Err(err) if err.code == ErrorCode::ErasedSubject => {
                sync.blank_erased_row(row)?;
                page.last_seq = row.seq;
                page.consumed += 1;
                continue;
            }
            read => read?,
        };
        let (count, served) = measure(read)?;
        let Some((size, mutation)) = served else {
            sync.dead_letter_open(&over_bound_record(row, count))?;
            page.last_seq = row.seq;
            page.consumed += 1;
            continue;
        };
        if !page.mutations.is_empty()
            && (bytes.saturating_add(size) > crate::PULL_RESPONSE_BYTE_BUDGET
                || values.saturating_add(count) > MAX_PUSH_VALUES)
        {
            break;
        }
        bytes = bytes.saturating_add(size);
        values = values.saturating_add(count);
        page.mutations.push(mutation);
        page.last_seq = row.seq;
        page.consumed += 1;
    }
    Ok(page)
}

/// One journal row read back for a pull page.
enum RowRead {
    /// The wire mutation the row serves.
    Served(Box<SyncMutation>),
    /// The row's stored or opened payload holds this many JSON values, more
    /// than [`MAX_PUSH_VALUES`]; it was counted on the bytes and never parsed.
    OverBound(usize),
}

/// The value count of one read row and, when it is within
/// [`MAX_PUSH_VALUES`], its serialized size and its mutation.
fn measure(read: RowRead) -> Result<(usize, Option<(usize, SyncMutation)>), AmError> {
    let mutation = match read {
        RowRead::Served(mutation) => *mutation,
        RowRead::OverBound(count) => return Ok((count, None)),
    };
    let encoded = serde_json::to_vec(&mutation)
        .map_err(|e| AmError::new(ErrorCode::Internal, format!("measure pull row: {e}")))?;
    let count = json_value_bound(&encoded);
    if count > MAX_PUSH_VALUES {
        return Ok((count, None));
    }
    Ok((count, Some((encoded.len(), mutation))))
}

/// The open dead letter that records one withheld row on the serving store.
fn over_bound_record(row: &SyncJournalRow, count: usize) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: row.sync_mutation_id.clone(),
        bank_id: row.bank_id.clone(),
        reason_code: REASON_OVER_VALUE_BOUND.to_owned(),
        detail: format!(
            "journal row holds {count} JSON values, more than {MAX_PUSH_VALUES}; \
             withheld from the pull page and kept in the journal"
        ),
        envelope_json: row.content_sealed.clone().unwrap_or_default(),
        status: DeadLetterStatus::Open,
        first_seen: row.created_at.clone(),
        last_error: None,
        updated_at: None,
        copy_owner: row.copy_owner.clone(),
    }
}
/// Read one journal row back into its wire mutation.
///
/// The stored bytes of a client-encrypted row, and the opened bytes plus the
/// admission receipt of a server-sealed row, are counted before any parse, so a
/// row past [`MAX_PUSH_VALUES`] never builds its tree.
fn journal_row_to_mutation(
    kms: &dyn DekProvider,
    row: &SyncJournalRow,
) -> Result<RowRead, AmError> {
    let sealed = row.content_sealed.as_deref().unwrap_or_default();
    if row.client_encrypted {
        if sealed.is_empty() {
            return Err(AmError::new(
                ErrorCode::Internal,
                format!(
                    "client-encrypted journal row {} has no ciphertext",
                    row.sync_mutation_id
                ),
            ));
        }
        let count = json_value_bound(sealed.as_bytes());
        if count > MAX_PUSH_VALUES {
            return Ok(RowRead::OverBound(count));
        }
        return serde_json::from_str(sealed)
            .map(|m| RowRead::Served(Box::new(m)))
            .map_err(|e| AmError::new(ErrorCode::Internal, format!("bad cipher row: {e}")));
    }
    // A journal row sealed by a KMS-less writer stores no content. Serve empty
    // logical content with its routing metadata rather than failing the whole
    // pull page on an unsealed row.
    let opened = if sealed.is_empty() {
        None
    } else {
        Some(crate::journal_row::open_journal_bytes(row, sealed, kms)?)
    };
    let receipt = row.admission_receipt.as_deref();
    let count = opened.as_deref().map_or(0, json_value_bound)
        + receipt.map_or(0, |s| json_value_bound(s.as_bytes()));
    if count > MAX_PUSH_VALUES {
        return Ok(RowRead::OverBound(count));
    }
    let content = match opened {
        None => serde_json::json!({}),
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| AmError::new(ErrorCode::Internal, format!("bad journal content: {e}")))?,
    };
    Ok(RowRead::Served(Box::new(SyncMutation {
        sync_mutation_id: row.sync_mutation_id.clone(),
        bank: row.bank_id.clone(),
        entity_kind: row.entity_kind.clone(),
        entity_id: row.entity_id.clone(),
        op: row.op.clone(),
        transaction_time: row.transaction_time.clone(),
        device_id: row.device_id.clone(),
        content: SyncContent::Plain(content),
        content_hash: row.content_hash.clone(),
        admission_receipt: receipt.and_then(|s| serde_json::from_str(s).ok()),
    })))
}

#[cfg(test)]
#[path = "server_pull_tests.rs"]
mod server_pull_tests;

#[cfg(test)]
#[path = "server_pull_withhold_tests.rs"]
mod server_pull_withhold_tests;

#[cfg(test)]
#[path = "server_pull_erased_tests.rs"]
mod server_pull_erased_tests;

#[cfg(test)]
#[path = "server_pull_read_tests.rs"]
mod server_pull_read_tests;
