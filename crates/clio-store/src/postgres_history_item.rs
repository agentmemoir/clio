// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres read of one correction chain.
//!
//! ## Owns
//! - The chain-pointer and member-row queries, and the erased check of a member
//!
//! ## Does not own
//! - The chain walk and the version shape (see `history_item`)
//! - The `HistoryStore` delegation (see `postgres_history_read`)
//!
//! ## Boundary
//!
//! Changes to this SQL should normally require changes here. Changes to what
//! a chain is should not.
//!
//! Keep this module focused on the Postgres chain read.

use super::{ItemLink, ItemVersion, VersionRow, chain_ids, versions};
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::subject_is_shredded_postgres_tx;
use clio_types::AmError;
use postgres::{GenericClient, Transaction};

impl PostgresStore {
    pub(crate) fn item_versions_impl(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<Vec<ItemVersion>, AmError> {
        let (rows, links) = self.with_client(|client| {
            let mut tx = client.transaction().am("item chain begin")?;
            if member(&mut tx, bank_id, item_id)?.is_none() {
                return Ok((Vec::new(), Vec::new()));
            }
            let links = links(&mut tx, bank_id)?;
            let mut rows = Vec::new();
            for id in chain_ids(item_id, &links) {
                rows.extend(member(&mut tx, bank_id, &id)?);
            }
            tx.commit().am("item chain commit")?;
            Ok((rows, links))
        })?;
        versions(self.kms().as_ref(), rows, &links)
    }
}

/// Every row of the bank that points at another one.
pub(crate) fn links(
    client: &mut impl GenericClient,
    bank_id: &str,
) -> Result<Vec<ItemLink>, AmError> {
    let rows = client
        .query(
            "SELECT id, corrects_item_id, superseded_by_id FROM items
             WHERE bank_id = $1
               AND (corrects_item_id IS NOT NULL OR superseded_by_id IS NOT NULL)",
            &[&bank_id],
        )
        .am("item chain links query")?;
    Ok(rows
        .iter()
        .map(|r| ItemLink {
            id: r.get(0),
            corrects: r.get(1),
            superseded_by: r.get(2),
        })
        .collect())
}

/// The row of `item_id` in the bank, without content once it is erased.
fn member(
    tx: &mut Transaction<'_>,
    bank_id: &str,
    item_id: &str,
) -> Result<Option<VersionRow>, AmError> {
    let row = tx
        .query_opt(
            "SELECT subject_id, content_ciphertext, valid_from, valid_until, tx_from, tx_until,
                    discarded_at IS NOT NULL
             FROM items WHERE id = $1 AND bank_id = $2",
            &[&item_id, &bank_id],
        )
        .am("item chain member")?;
    let Some(row) = row else {
        return Ok(None);
    };
    let subject: Option<String> = row.get(0);
    let mut version = VersionRow {
        id: item_id.to_owned(),
        content: row.get(1),
        valid_from: row.get(2),
        valid_until: row.get(3),
        tx_from: row.get(4),
        tx_until: row.get(5),
        discarded: row.get(6),
    };
    if let Some(subject) = subject
        && subject_is_shredded_postgres_tx(tx, bank_id, &subject)?
    {
        version.content = None;
    }
    Ok(Some(version))
}

#[cfg(test)]
#[path = "postgres_history_item_tests.rs"]
mod postgres_history_item_tests;
