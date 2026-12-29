// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the stored MemTree of a bank with its
//! count, and for storing a change of it as one transaction.
//!
//! A tree in memory is current while its bank records the count it last matched.
//! A change stored here raises the count, as an erasure does, so the tree of
//! another process learns that it has to read the bank again.
//!
//! ## Owns
//! - The count and every node of a bank, read together
//! - The write that stores all the nodes of a change or none, comparing and raising
//!   the count, for SQLite and Postgres
//! - The stored form of the gists of such a set of nodes
//! - The write of one node against the count
//! - Which items may get a leaf they lack (`memtree_unplaced`)
//!
//! ## Does not own
//! - The row SQL (`sqlite_memtree`, `postgres_memtree`)
//! - The count itself and what an erasure does with it (`memtree_erasures`)
//! - How one gist is sealed (`memtree_seal`)
//!
//! ## Boundary
//!
//! Changes to how a change of a tree is stored should normally require changes here.
//!
//! Keep this module focused on what a tree reads and writes for its whole bank.

use crate::dek::DekProvider;
use crate::distilled_source_guard::share_unit_writes;
use crate::memtree_erasures::{RAISE, count_key, count_postgres, count_sqlite};
use crate::memtree_model::MemTreeNodeRecord;
use crate::memtree_seal::{seal_gist, try_open_gist};
use crate::migrate::IntoAmError;
use crate::subject_slot::begin_subject_write;
use clio_types::{AmError, ErrorCode};
use memtree_unplaced::{ineligible_postgres, ineligible_sqlite};

#[path = "memtree_unplaced.rs"]
pub(crate) mod memtree_unplaced;

/// The nodes in their stored form, each gist sealed.
///
/// # Errors
/// Missing or destroyed key, or AEAD failure.
pub(crate) fn sealed_nodes(
    kms: &dyn DekProvider,
    nodes: &[MemTreeNodeRecord],
) -> Result<Vec<MemTreeNodeRecord>, AmError> {
    let mut sealed = nodes.to_vec();
    for node in &mut sealed {
        node.summary_gist = seal_gist(kms, node)?;
    }
    Ok(sealed)
}

/// Open the stored gist of each node in place.
///
/// # Errors
/// The key store cannot be read. A tree built without its texts would store them
/// as none.
pub(crate) fn open_gists(
    kms: &dyn DekProvider,
    nodes: &mut [MemTreeNodeRecord],
) -> Result<(), AmError> {
    for node in nodes {
        let stored = node.summary_gist.take();
        node.summary_gist = try_open_gist(kms, &node.bank_id, &node.id, stored.as_deref())?;
    }
    Ok(())
}

/// Refuse a node of another bank: the count of `bank_id` guards its own nodes.
fn check_bank(node: &MemTreeNodeRecord, bank_id: &str) -> Result<(), AmError> {
    if node.bank_id == bank_id {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::InvalidArgument,
        format!("memtree node `{}` is not of bank `{bank_id}`", node.id),
    ))
}

/// The count of `bank_id` and its nodes, gists still sealed. The count is read
/// first, so it is never newer than the nodes.
pub(crate) fn rows_sqlite(
    conn: &rusqlite::Connection,
    bank_id: &str,
) -> Result<(i64, Vec<MemTreeNodeRecord>), AmError> {
    let count = count_sqlite(conn, bank_id)?;
    Ok((count, crate::sqlite_memtree::of_bank(conn, bank_id)?))
}

/// The Postgres twin of [`rows_sqlite`].
pub(crate) fn rows_postgres(
    client: &mut postgres::Client,
    bank_id: &str,
) -> Result<(i64, Vec<MemTreeNodeRecord>), AmError> {
    let count = count_postgres(client, bank_id)?;
    Ok((count, crate::postgres_memtree::of_bank(client, bank_id)?))
}

/// Store `node`, unless its bank records another count of erasures than `seen`.
/// Returns whether the node was stored.
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn upsert_sqlite(
    conn: &mut rusqlite::Connection,
    node: &MemTreeNodeRecord,
    seen: i64,
) -> Result<bool, AmError> {
    // The write lock is held from the start, so no erasure comes between.
    let tx = begin_subject_write(conn, "memtree upsert begin")?;
    if count_sqlite(&tx, &node.bank_id)? != seen {
        return Ok(false);
    }
    crate::sqlite_memtree::upsert(&tx, node)?;
    tx.commit().am("memtree upsert commit")?;
    Ok(true)
}

/// The Postgres twin of [`upsert_sqlite`].
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn upsert_postgres(
    client: &mut impl postgres::GenericClient,
    node: &MemTreeNodeRecord,
    seen: i64,
) -> Result<bool, AmError> {
    let mut tx = client.transaction().am("memtree upsert begin")?;
    share_unit_writes(&mut tx, &node.bank_id)?;
    if count_postgres(&mut tx, &node.bank_id)? != seen {
        return Ok(false);
    }
    crate::postgres_memtree::upsert(&mut tx, node)?;
    tx.commit().am("memtree upsert commit")?;
    Ok(true)
}

/// Store `nodes` and raise the count of `bank_id`, unless the bank records another
/// count than `seen`, or an item of `backfilled` may get no leaf now.
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn commit_sqlite(
    conn: &mut rusqlite::Connection,
    bank_id: &str,
    nodes: &[MemTreeNodeRecord],
    seen: i64,
    backfilled: &[String],
) -> Result<bool, AmError> {
    // The write lock is held from the start, so no other change comes between.
    let tx = begin_subject_write(conn, "memtree commit begin")?;
    if count_sqlite(&tx, bank_id)? != seen
        || !ineligible_sqlite(&tx, bank_id, backfilled)?.is_empty()
    {
        return Ok(false);
    }
    for node in nodes {
        check_bank(node, bank_id)?;
        crate::sqlite_memtree::upsert(&tx, node)?;
    }
    tx.execute(RAISE, [count_key(bank_id)])
        .am("memtree commit count")?;
    tx.commit().am("memtree commit")?;
    Ok(true)
}

/// The Postgres twin of [`commit_sqlite`].
///
/// # Errors
/// Validation or storage failures.
pub(crate) fn commit_postgres(
    client: &mut postgres::Client,
    bank_id: &str,
    nodes: &[MemTreeNodeRecord],
    seen: i64,
    backfilled: &[String],
) -> Result<bool, AmError> {
    let mut tx = client.transaction().am("memtree commit begin")?;
    share_unit_writes(&mut tx, bank_id)?;
    if !ineligible_postgres(&mut tx, bank_id, backfilled)?.is_empty() {
        return Ok(false);
    }
    // Raising the count locks its row, so a concurrent change of the bank waits
    // here and then finds another count. A dropped transaction raises nothing.
    let raise = format!("{RAISE} RETURNING CAST(value AS BIGINT)");
    let raised: i64 = tx
        .query_one(&raise, &[&count_key(bank_id)])
        .am("memtree commit count")?
        .get(0);
    if raised != seen + 1 {
        return Ok(false);
    }
    for node in nodes {
        check_bank(node, bank_id)?;
        crate::postgres_memtree::upsert(&mut tx, node)?;
    }
    tx.commit().am("memtree commit")?;
    Ok(true)
}

#[cfg(test)]
#[path = "memtree_bank_tests.rs"]
mod memtree_bank_tests;
