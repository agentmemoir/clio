// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the rows of one bank that tie its items
//! to the items they were built from, for an erasure and a discard.
//!
//! ## Owns
//! - The reads of the unit edges, the unit records, the removed sources, and the
//!   corrected copies, for SQLite and Postgres
//! - Keeping a unit record that does not decode in the result, by its id
//!
//! ## Does not own
//! - What ties an item to the items it was built from (`distilled_referrers`)
//! - The purge of the items found (`sqlite_erase_purge`,
//!   `postgres_erase::derived_purge`)
//!
//! ## Boundary
//!
//! Changes to which rows an erasure reads to find derived items should normally
//! require changes here. Changes to what those rows mean should not.
//!
//! Keep this module focused on reading the links of one bank.

use crate::distilled_referrers::UnitLinks;
use crate::distilled_unit::{DistilledUnitRecord, HUB_DISTILL_EDGE_RELATIONSHIP};
use crate::migrate::IntoAmError;
use crate::{postgres_distilled_unit, sqlite_distilled_unit};
use clio_types::AmError;

/// The unit edges of the bank `$1`: the unit item, the quoted item.
const EDGES: &str = "SELECT source_id, target_id FROM assoc_edges
    WHERE bank_id = $1 AND relationship = $2";

/// The removed sources of the bank's units: the unit id, the audit detail.
const REMOVED: &str = "SELECT item_id, detail_json FROM audit_events
    WHERE bank_id = $1 AND operation = $2
      AND item_id IN (SELECT item_id FROM distilled_units WHERE bank_id = $1)";

/// The audit operation of a source a discard removed from a unit.
pub(crate) const SOURCE_REMOVED_OPERATION: &str = "hub_distill_source_removed";

/// The corrected copies of the bank `$1`: the copy, the item it replaces.
const CORRECTED: &str = "SELECT id, corrects_item_id FROM items
    WHERE bank_id = $1 AND corrects_item_id IS NOT NULL";

/// The items of `bank_id` built from `item_ids`, by the rule of
/// [`UnitLinks::built_from`].
///
/// # Errors
/// Storage failures.
pub(crate) fn distilled_referrers_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    item_ids: &[String],
) -> Result<Vec<String>, AmError> {
    Ok(unit_links_sqlite(tx, bank_id)?.built_from(item_ids))
}

/// The rows of `bank_id` that tie its items to the items they were built from.
///
/// # Errors
/// Storage failures.
pub(crate) fn unit_links_sqlite(
    tx: &rusqlite::Connection,
    bank_id: &str,
) -> Result<UnitLinks, AmError> {
    let pairs = |sql: &str, params: &[&str]| {
        let mut stmt = tx.prepare(sql).am("erase derived prepare")?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .am("erase derived query")?;
        rows.collect::<Result<_, _>>().am("erase derived row")
    };
    let mut links = UnitLinks {
        edges: pairs(EDGES, &[bank_id, HUB_DISTILL_EDGE_RELATIONSHIP])?,
        removed: pairs(REMOVED, &[bank_id, SOURCE_REMOVED_OPERATION])?,
        corrected: pairs(CORRECTED, &[bank_id])?,
        ..UnitLinks::default()
    };
    (links.records, links.unreadable) = unit_records_sqlite(tx, bank_id)?;
    Ok(links)
}

/// The unit records of `bank_id`, and the unit ids of those that do not decode.
///
/// # Errors
/// Storage failures.
fn unit_records_sqlite(
    tx: &rusqlite::Connection,
    bank_id: &str,
) -> Result<(Vec<DistilledUnitRecord>, Vec<String>), AmError> {
    let (mut records, mut unreadable) = (Vec::new(), Vec::new());
    let mut stmt = tx
        .prepare(&sqlite_distilled_unit::select_bank())
        .am("bank units prepare")?;
    let mut rows = stmt.query([bank_id]).am("bank units query")?;
    while let Some(row) = rows.next().am("bank unit")? {
        match sqlite_distilled_unit::map_row(row) {
            Ok(record) => records.push(record),
            Err(_) => unreadable.push(row.get("item_id").am("bank unit id")?),
        }
    }
    Ok((records, unreadable))
}

/// The unit records of `bank_id` that name `removed_id` as a claim, for its
/// discard. A record that does not decode names nothing and could not be written
/// back, so it is left as it is, with a warning, and does not stop the discard.
///
/// # Errors
/// Storage failures.
pub(crate) fn units_claiming_sqlite(
    tx: &rusqlite::Transaction<'_>,
    bank_id: &str,
    removed_id: &str,
) -> Result<Vec<DistilledUnitRecord>, AmError> {
    Ok(claiming(unit_records_sqlite(tx, bank_id)?, removed_id))
}

fn claiming(
    (mut records, unreadable): (Vec<DistilledUnitRecord>, Vec<String>),
    removed_id: &str,
) -> Vec<DistilledUnitRecord> {
    for unit_id in unreadable {
        clio_config::log::warn("distilled_unit_unreadable", &[("unit", unit_id.as_str())]);
    }
    records.retain(|record| record.claim_ids().contains(removed_id));
    records
}

/// The Postgres twin of [`distilled_referrers_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn distilled_referrers_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    item_ids: &[String],
) -> Result<Vec<String>, AmError> {
    Ok(unit_links_postgres(tx, bank_id)?.built_from(item_ids))
}

/// The Postgres twin of [`unit_links_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn unit_links_postgres(
    tx: &mut impl postgres::GenericClient,
    bank_id: &str,
) -> Result<UnitLinks, AmError> {
    let mut pairs = |sql: &str, params: &[&(dyn postgres::types::ToSql + Sync)]| {
        let rows = tx.query(sql, params).am("erase derived query")?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    };
    let mut links = UnitLinks {
        edges: pairs(EDGES, &[&bank_id, &HUB_DISTILL_EDGE_RELATIONSHIP])?,
        removed: pairs(REMOVED, &[&bank_id, &SOURCE_REMOVED_OPERATION])?,
        corrected: pairs(CORRECTED, &[&bank_id])?,
        ..UnitLinks::default()
    };
    (links.records, links.unreadable) = unit_records_postgres(tx, bank_id)?;
    Ok(links)
}

/// The Postgres twin of [`unit_records_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn unit_records_postgres(
    tx: &mut impl postgres::GenericClient,
    bank_id: &str,
) -> Result<(Vec<DistilledUnitRecord>, Vec<String>), AmError> {
    let (mut records, mut unreadable) = (Vec::new(), Vec::new());
    let rows = tx
        .query(&postgres_distilled_unit::select_bank(), &[&bank_id])
        .am("bank units query")?;
    for row in &rows {
        match postgres_distilled_unit::map_row(row) {
            Ok(record) => records.push(record),
            Err(_) => unreadable.push(row.get("item_id")),
        }
    }
    Ok((records, unreadable))
}

/// The Postgres twin of [`units_claiming_sqlite`].
///
/// # Errors
/// Storage failures.
pub(crate) fn units_claiming_postgres(
    tx: &mut postgres::Transaction<'_>,
    bank_id: &str,
    removed_id: &str,
) -> Result<Vec<DistilledUnitRecord>, AmError> {
    Ok(claiming(unit_records_postgres(tx, bank_id)?, removed_id))
}

#[cfg(test)]
#[path = "distilled_referrer_rows_tests.rs"]
mod distilled_referrer_rows_tests;
