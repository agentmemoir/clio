// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for removing the names a generated belief
//! subject leaves after its move: the key row the move marked, and the
//! key-store slot of the same name. Both hold the proposition text.
//!
//! ## Owns
//! - The sweep of marked key rows and their key-store slots, for SQLite and
//!   Postgres
//!
//! ## Does not own
//! - The move itself and the mark (`belief_subject`)
//! - The journal reseal that moves journal rows off the old slot
//!   (`journal_seal`)
//! - Key custody (`dek`)
//!
//! ## Boundary
//!
//! Changes to when an old generated subject's name is removed should
//! normally require changes here. Changes to the move should not.
//!
//! Keep this module focused on removing old generated subject names.
//!
//! The sweep runs after the open has committed the move, so a rolled-back
//! move never loses the key its beliefs are still sealed under. A row is swept
//! only while no record names its subject and no server-sealed journal row is
//! still sealed under its slot; otherwise it stays marked and the next open
//! tries again. The key row is deleted and the slot removed in one
//! transaction, so a crash between them leaves the row for the next open.
//! Postgres takes one transaction for each group of rows, because its lock
//! table has a fixed size.

use crate::belief_subject::{MOVED, unnamed};
use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::journal_seal::{BATCH, BELIEF_HEAD};
use crate::migrate::IntoAmError;
use clio_types::AmError;
use std::collections::HashSet;

/// Marked key rows whose subject no record names.
fn candidates() -> String {
    format!(
        "SELECT subject_id FROM subject_keys WHERE dek_ref = '{MOVED}'{}",
        unnamed("subject_keys.subject_id")
    )
}

/// Server-sealed journal rows sealed under a `belief:` slot.
fn journal_scan() -> String {
    format!(
        "SELECT content_sealed FROM sync_mutations WHERE encrypted = 0 \
         AND content_sealed IS NOT NULL AND substr(content_sealed, 1, {}) = '{BELIEF_HEAD}'",
        BELIEF_HEAD.len()
    )
}

/// Delete one marked row while no record names its subject.
fn delete(p: &str) -> String {
    format!(
        "DELETE FROM subject_keys WHERE subject_id = {p} AND dek_ref = '{MOVED}'{}",
        unnamed(p)
    )
}

/// The slots the scanned journal rows are sealed under.
fn sealed_slots(rows: impl IntoIterator<Item = String>) -> HashSet<String> {
    rows.into_iter()
        .filter_map(|raw| CiphertextEnvelope::from_storage_string(&raw).ok())
        .map(|envelope| envelope.subject_id)
        .collect()
}

/// Remove every marked key row of an old generated subject, and its key-store
/// slot. Returns the number removed. A database with nothing marked runs one
/// filtered read.
///
/// # Errors
/// Storage failures, or a key store that cannot be written.
pub(crate) fn sweep_sqlite(
    conn: &mut rusqlite::Connection,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .am("belief name sweep begin")?;
    let found: Vec<String> = {
        let mut stmt = tx.prepare(&candidates()).am("belief name sweep scan")?;
        let mapped = stmt
            .query_map([], |r| r.get(0))
            .am("belief name sweep scan")?;
        mapped
            .collect::<Result<_, _>>()
            .am("belief name sweep row")?
    };
    if found.is_empty() {
        return Ok(0);
    }
    let sealed = {
        let mut stmt = tx.prepare(&journal_scan()).am("belief name journal scan")?;
        let mapped = stmt
            .query_map([], |r| r.get(0))
            .am("belief name journal scan")?;
        sealed_slots(
            mapped
                .collect::<Result<Vec<String>, _>>()
                .am("belief name journal row")?,
        )
    };
    let mut removed = 0;
    for subject in found.iter().filter(|s| !sealed.contains(*s)) {
        if tx
            .execute(&delete("?1"), [subject])
            .am("belief name sweep delete")?
            == 1
        {
            kms.forget_dek(subject)?;
            removed += 1;
        }
    }
    tx.commit().am("belief name sweep commit")?;
    Ok(removed)
}

/// The Postgres twin of [`sweep_sqlite`], in one transaction for every
/// [`BATCH`] marked rows. Each subject is locked the way an erasure or a write
/// locks it before its row is checked, and the subjects of a group in byte
/// order, the order every write of several subjects takes.
///
/// # Errors
/// Storage failures, or a key store that cannot be written.
pub(crate) fn sweep_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let mut found: Vec<String> = client
        .query(&candidates(), &[])
        .am("belief name sweep scan")?
        .iter()
        .map(|r| r.get(0))
        .collect();
    if found.is_empty() {
        return Ok(0);
    }
    found.sort_unstable();
    let sealed = sealed_slots(
        client
            .query(&journal_scan(), &[])
            .am("belief name journal scan")?
            .iter()
            .map(|r| r.get::<_, String>(0)),
    );
    let mut removed = 0;
    for group in found.chunks(BATCH) {
        let mut tx = client.transaction().am("belief name sweep begin")?;
        for subject in group.iter().filter(|s| !sealed.contains(*s)) {
            crate::postgres_memory::lock_subject_write_tx(&mut tx, subject)?;
            if tx
                .execute(&delete("$1"), &[subject])
                .am("belief name sweep delete")?
                == 1
            {
                kms.forget_dek(subject)?;
                removed += 1;
            }
        }
        tx.commit().am("belief name sweep commit")?;
    }
    Ok(removed)
}

#[cfg(test)]
#[path = "belief_subject_sweep_tests.rs"]
mod belief_subject_sweep_tests;
