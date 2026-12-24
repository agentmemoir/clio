// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres compliance-tombstone insert
//! SQL used by the erasure transaction.
//!
//! ## Owns
//! - The Postgres `compliance_tombstones` insert for subject- and item-level rows
//!
//! ## Does not own
//! - The erasure transaction orchestration (`postgres_erase`)
//! - Tombstone reads (`postgres_erase_read`)
//! - SQLite parity (see `sqlite_erase`)
//!
//! ## Boundary
//!
//! Changes to tombstone SQL should normally require changes here. Changes to
//! transaction ordering should require `postgres_erase`.
//!
//! Keep this module focused on the Postgres tombstone insert.

use crate::compliance_store::SubjectEraseSpec;
use crate::erase_ledger::tombstone_id;
use crate::migrate::IntoAmError;
use clio_types::AmError;

/// Insert one tombstone, unless the ledger of the request in this bank has it:
/// the row of the item, or for the subject any row. The columns decide, so a row
/// an earlier build named differently counts. Returns the rows inserted.
///
/// # Errors
/// Storage failures.
pub(crate) fn insert_tombstone(
    tx: &mut postgres::Transaction<'_>,
    spec: &SubjectEraseSpec<'_>,
    subject_hash: &str,
    item_hash: Option<&str>,
    category: Option<&str>,
) -> Result<usize, AmError> {
    tx.execute(
        "INSERT INTO compliance_tombstones (
            id, bank_id, request_id, legal_basis, subject_hash, item_id_hash,
            category, reason_code, deleted_at
         ) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
         WHERE NOT EXISTS (
            SELECT 1 FROM compliance_tombstones
            WHERE bank_id = $2 AND request_id = $3 AND subject_hash = $5
              AND ($6::text IS NULL OR item_id_hash = $6))",
        &[
            &tombstone_id(spec.bank_id, spec.request_id, subject_hash, item_hash),
            &spec.bank_id,
            &spec.request_id,
            &spec.legal_basis,
            &subject_hash,
            &item_hash,
            &category,
            &spec.reason_code,
            &spec.deleted_at,
        ],
    )
    .am("tombstone insert")
    .map(|rows| rows as usize)
}

#[cfg(test)]
mod tests {
    use super::insert_tombstone;
    use crate::embedding_space::embedding_space_pg_space_tests::base_url;
    use crate::erase_test_support::{local_kms, spec};
    use crate::migrate::IntoAmError;
    use crate::{PostgresStore, ScopedSchema};

    #[test]
    fn a_row_is_inserted_once_for_each_bank_and_item() {
        let _guard = crate::lock_pg_test();
        let schema = ScopedSchema::new(&base_url());
        let store = PostgresStore::open(schema.url(), local_kms()).unwrap();
        let inserted = [
            ("bank-a", Some("item-1")),
            ("bank-a", Some("item-1")),
            ("bank-a", Some("item-2")),
            ("bank-a", None),
            ("bank-b", None),
            ("bank-b", None),
        ]
        .map(|(bank, item)| {
            store
                .with_client(|client| {
                    let mut tx = client.transaction().am("begin")?;
                    let spec = spec(bank, "subject", "request");
                    let rows = insert_tombstone(&mut tx, &spec, "hash", item, None)?;
                    tx.commit().am("commit")?;
                    Ok(rows)
                })
                .unwrap()
        });
        assert_eq!(inserted, [1, 0, 1, 0, 1, 0]);
    }
}
