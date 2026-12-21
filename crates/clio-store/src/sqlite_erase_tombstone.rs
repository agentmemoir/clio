// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for writing the SQLite compliance-erasure
//! tombstone row that records one erased subject or item.
//!
//! ## Owns
//! - The `compliance_tombstones` insert used by the SQLite erasure transaction
//!
//! ## Does not own
//! - The erasure transaction order, the purge, and the DEK destruction (`sqlite_erase`)
//! - The Postgres tombstone (`postgres_erase`)
//!
//! ## Boundary
//!
//! Changes to the `compliance_tombstones` columns should normally require
//! changes here. Changes to the erasure transaction order should not require
//! changes here.
//!
//! Keep this module focused on the SQLite erasure tombstone insert.

use crate::compliance_store::SubjectEraseSpec;
use crate::migrate::IntoAmError;
use clio_types::AmError;
use rusqlite::params;

pub(crate) fn insert_tombstone(
    tx: &rusqlite::Transaction<'_>,
    spec: &SubjectEraseSpec<'_>,
    subject_hash: &str,
    item_hash: Option<&str>,
    category: Option<&str>,
) -> Result<(), AmError> {
    let suffix = item_hash.unwrap_or(subject_hash);
    tx.execute(
        "INSERT INTO compliance_tombstones (
            id, bank_id, request_id, legal_basis, subject_hash, item_id_hash,
            category, reason_code, deleted_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            format!("ct-{}-{}", spec.request_id, suffix),
            spec.bank_id,
            spec.request_id,
            spec.legal_basis,
            subject_hash,
            item_hash,
            category,
            spec.reason_code,
            spec.deleted_at,
        ],
    )
    .am("tombstone insert")?;
    Ok(())
}
