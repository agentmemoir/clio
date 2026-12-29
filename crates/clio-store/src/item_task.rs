// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the task id of a stored item: the id a write
//! named, or a task or failure record carries, which the leaf of the item takes.
//!
//! ## Owns
//! - The `ItemTaskStore` supertrait of `MemTreeErasureStore`
//! - Its SQLite and Postgres reads and create, and the write of the column
//!
//! ## Does not own
//! - The column of a task or failure carrier (the history writes)
//! - Clearing it on erasure (the note purge of an erasure)
//! - The task id of a correction successor (the correction writes)
//!
//! ## Boundary
//!
//! Changes to how an item takes or reports its task id should normally require
//! changes here. Changes to how a tree places leaves should not require changes
//! here.
//!
//! Keep this module focused on the task id of an item.

use crate::batch_model::BatchWrite;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::sqlite::SqliteStore;
use clio_types::{AmError, ErrorCode, MemoryItem};
use std::collections::BTreeMap;

/// The task id of the stored items of a bank.
pub trait ItemTaskStore {
    /// The task id of each of `item_ids` that has one.
    ///
    /// A backend that does not override this keeps the default, which names none.
    ///
    /// # Errors
    /// Storage failures.
    fn item_task_ids(
        &self,
        _bank_id: &str,
        _item_ids: &[String],
    ) -> Result<BTreeMap<String, String>, AmError> {
        Ok(BTreeMap::new())
    }

    /// Create `item` under `task_id`, in one transaction.
    ///
    /// # Errors
    /// Validation or storage failures. A backend that does not override this
    /// records no task id and refuses.
    fn create_memory_item_in_task(
        &self,
        _item: &MemoryItem,
        _actor: &str,
        _task_id: &str,
    ) -> Result<(), AmError> {
        Err(AmError::new(
            ErrorCode::Internal,
            "this store records no task id",
        ))
    }
}

impl ItemTaskStore for SqliteStore {
    fn item_task_ids(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<BTreeMap<String, String>, AmError> {
        let ids = serde_json::to_string(item_ids).expect("item ids serialize");
        self.with_conn(|conn| {
            conn.prepare(
                "SELECT id, task_id FROM items WHERE bank_id = ?1 AND task_id IS NOT NULL
                   AND id IN (SELECT value FROM json_each(?2))",
            )
            .and_then(|mut rows| {
                rows.query_map([bank_id, &ids], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .am("item task ids")
        })
    }

    fn create_memory_item_in_task(
        &self,
        item: &MemoryItem,
        actor: &str,
        task_id: &str,
    ) -> Result<(), AmError> {
        self.create_memory_item_in(item, actor, Some(task_id))
    }
}

impl ItemTaskStore for PostgresStore {
    fn item_task_ids(
        &self,
        bank_id: &str,
        item_ids: &[String],
    ) -> Result<BTreeMap<String, String>, AmError> {
        self.with_client(|client| {
            let rows = client
                .query(
                    "SELECT id, task_id FROM items WHERE bank_id = $1 AND task_id IS NOT NULL
                       AND id = ANY($2)",
                    &[&bank_id, &item_ids],
                )
                .am("item task ids")?;
            Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
        })
    }

    fn create_memory_item_in_task(
        &self,
        item: &MemoryItem,
        actor: &str,
        task_id: &str,
    ) -> Result<(), AmError> {
        self.create_memory_item_in(item, actor, Some(task_id))
    }
}

/// The bank and id of the item `write` stores.
pub(crate) fn target(write: &BatchWrite) -> Result<(&str, &str), AmError> {
    let item = match write.inner() {
        BatchWrite::PutOpaqueItem { item, .. } => Some((&item.bank_id, &item.id)),
        write => write.created_item().map(|item| (&item.bank_id, &item.id)),
    };
    item.map(|(bank, id)| (bank.as_str(), id.as_str()))
        .ok_or_else(|| AmError::new(ErrorCode::InvalidArgument, "a task id needs an item write"))
}

/// Give a stored item its task id, inside the transaction of its write.
pub(crate) fn set_sqlite(
    tx: &rusqlite::Transaction<'_>,
    (bank_id, item_id): (&str, &str),
    task_id: &str,
) -> Result<(), AmError> {
    tx.execute(
        "UPDATE items SET task_id = ?3 WHERE bank_id = ?1 AND id = ?2",
        [bank_id, item_id, task_id],
    )
    .am("item task id")?;
    Ok(())
}

/// The Postgres twin of [`set_sqlite`].
pub(crate) fn set_postgres(
    tx: &mut postgres::Transaction<'_>,
    (bank_id, item_id): (&str, &str),
    task_id: &str,
) -> Result<(), AmError> {
    tx.execute(
        "UPDATE items SET task_id = $3 WHERE bank_id = $1 AND id = $2",
        &[&bank_id, &item_id, &task_id],
    )
    .am("item task id")?;
    Ok(())
}

#[cfg(test)]
#[path = "item_task_tests.rs"]
mod item_task_tests;
