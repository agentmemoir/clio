// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for SQLite ungated memory-item repository primitives.
//!
//! ## Owns
//! - SQLite create/update/get for `MemoryItem` and snapshot/gist getters
//!
//! ## Does not own
//! - Domain validation (`clio-types`)
//! - DualContent seal helpers (`item_persist`)
//!
//! ## Boundary
//!
//! Changes to SQLite item SQL should normally require changes here.
//! Changes to Postgres item SQL should not require changes here.

use crate::distilled_unit::{HUB_DISTILLED, HUB_DISTILLED_CORRECTION};
use crate::erased_subject_rows::{SUBJECT_ERASED, refuse_erased_row_sqlite};
use crate::item_persist::{
    gist_missing, kind_columns, map_item_insert, missing_ciphertext, open_dual, require_actor,
    seal_dual, snapshot_missing, source_type_sql,
};
use crate::migrate::{IntoAmError, now_iso};
use crate::sqlite::SqliteStore;
use crate::subject_slot::{begin_subject_write, record_subject_key_sqlite};
use clio_types::{
    AmError, EpisodicType, EpistemicKind, ItemKind, MemoryItem, SemanticCategory, SourceType,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

/// Shared items column list (id … updated_at).
const ITEM_COLUMNS_SELECT: &str = "SELECT id, bank_id, subject_id, kind, category, episodic_type,
        epistemic_kind, source_type, confidence, admission_score, source_ref, content_ciphertext,
        valid_from, valid_until, tx_from, tx_until, created_at, updated_at FROM items";

/// Id-keyed item lookup with the shared column projection.
const ITEM_COLUMNS_QUERY: &str = "SELECT id, bank_id, subject_id, kind, category, episodic_type,
        epistemic_kind, source_type, confidence, admission_score, source_ref, content_ciphertext,
        valid_from, valid_until, tx_from, tx_until, created_at, updated_at
 FROM items WHERE id = ?1 AND bank_id = ?2";

/// Column tuple type shared by the item getters.
type ItemRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    String,
);

/// Pass `row` on unless it has no content because its subject is erased.
fn refuse_erased(conn: &Connection, row: Option<ItemRow>) -> Result<Option<ItemRow>, AmError> {
    if let Some((id, bank, .., None, _, _, _, _, _, _)) = &row {
        refuse_erased_row_sqlite(conn, bank, id)?;
    }
    Ok(row)
}

/// Read the shared column projection from one row.
fn map_item_columns(r: &rusqlite::Row<'_>) -> rusqlite::Result<ItemRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
        r.get(13)?,
        r.get(14)?,
        r.get(15)?,
        r.get(16)?,
        r.get(17)?,
    ))
}

/// Decrypt and type an item row; `None` passes through (missing / wrong bank).
fn map_item_row(
    kms: &dyn crate::dek::DekProvider,
    row: Option<ItemRow>,
) -> Result<Option<MemoryItem>, AmError> {
    let Some((
        id,
        bank_id,
        subject_id,
        kind,
        category,
        episodic_type,
        epistemic_kind,
        source_type,
        confidence,
        admission_score,
        source_ref,
        cipher,
        valid_from,
        valid_until,
        tx_from,
        tx_until,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let cipher = cipher
        .filter(|s| !s.is_empty())
        .ok_or_else(|| missing_ciphertext(&id))?;
    let dual = open_dual(kms, &id, &cipher)?;
    Ok(Some(MemoryItem {
        id,
        bank_id,
        subject_id,
        kind: ItemKind::parse(&kind)?,
        category: category.map(|c| SemanticCategory::parse(&c)).transpose()?,
        episodic_type: episodic_type.map(|t| EpisodicType::parse(&t)).transpose()?,
        epistemic_kind: EpistemicKind::parse(&epistemic_kind)?,
        source_type: source_type.map(|s| SourceType::parse(&s)).transpose()?,
        confidence,
        admission_score,
        source_ref,
        context: dual.context,
        snapshot: dual.snapshot,
        gist: dual.gist,
        valid_from,
        valid_until,
        tx_from,
        tx_until,
        created_at,
        updated_at,
    }))
}

/// Transaction-scoped item create: key-row write + items insert +
/// audit row + index-pending enqueue. Shared by the single-op path and the
/// atomic batch executor (`batch_sqlite`).
pub(crate) fn create_memory_item_tx(
    tx: &Transaction<'_>,
    item: &MemoryItem,
    cipher: &str,
    dek_ref: &str,
    actor: &str,
) -> Result<(), AmError> {
    let (category, episodic_type) = kind_columns(item);
    let source_type = source_type_sql(item);
    let ts = now_iso();
    tx.execute(
        "INSERT INTO banks (id, created_at, updated_at) VALUES (?1, ?2, ?2)
         ON CONFLICT (id) DO NOTHING",
        params![item.bank_id, item.created_at],
    )
    .am("bank register")?;
    record_subject_key_sqlite(tx, &item.bank_id, &item.subject_id, dek_ref, &ts)?;
    map_item_insert(
        tx.execute(
            "INSERT INTO items (
                id, bank_id, kind, category, episodic_type, epistemic_kind, source_type,
                confidence, admission_score, source_ref, content_ciphertext, subject_id,
                valid_from, valid_until, tx_from, tx_until, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16, ?17, ?18
             )",
            params![
                item.id,
                item.bank_id,
                item.kind.as_str(),
                category,
                episodic_type,
                item.epistemic_kind.as_str(),
                source_type,
                item.confidence,
                item.admission_score,
                item.source_ref,
                cipher,
                item.subject_id,
                item.valid_from,
                item.valid_until,
                item.tx_from,
                item.tx_until,
                item.created_at,
                item.updated_at,
            ],
        )
        .map(|n| n as u64)
        .map_err(|e| e.to_string()),
    )?;
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, category, epistemic_kind,
            confidence, admission_score, actor, detail_json, created_at
         ) VALUES (?1, ?2, 'create_memory_item', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            format!("audit-{}-{ts}", item.id),
            item.bank_id,
            item.id,
            category,
            item.epistemic_kind.as_str(),
            item.confidence,
            item.admission_score,
            actor,
            crate::item_persist::context_audit_detail(item),
            ts,
        ],
    )
    .am("audit insert")?;
    crate::sqlite_index_queue::enqueue(tx, &item.bank_id, &item.id)?;
    crate::send_queue_sqlite::queue_if_passed(tx, &item.bank_id, "item", &item.id, actor)
}

/// Transaction-scoped ids of every open row of a subject, newest first: the
/// rows a `canonical_put` must close. A distilled unit takes its hub's subject,
/// so more than one row can be open.
pub(crate) fn active_item_ids_by_subject_tx(
    tx: &Transaction<'_>,
    bank_id: &str,
    subject_id: &str,
) -> Result<Vec<String>, AmError> {
    let mut stmt = tx
        .prepare(
            "SELECT id FROM items
              WHERE bank_id = ?1 AND subject_id = ?2 AND tx_until IS NULL
              ORDER BY tx_from DESC, id DESC",
        )
        .am("active items by subject")?;
    let rows = stmt
        .query_map(params![bank_id, subject_id], |row| row.get::<_, String>(0))
        .am("active items by subject")?;
    rows.collect::<Result<_, _>>().am("active items by subject")
}

impl SqliteStore {
    /// Ungated create. Public long-term tools must wrap with admission later.
    pub(crate) fn create_memory_item_impl(
        &self,
        item: &MemoryItem,
        actor: &str,
    ) -> Result<(), AmError> {
        self.create_memory_item_in(item, actor, None)
    }

    /// The create of [`Self::create_memory_item_impl`], under `task_id` when one is named.
    pub(crate) fn create_memory_item_in(
        &self,
        item: &MemoryItem,
        actor: &str,
        task_id: Option<&str>,
    ) -> Result<(), AmError> {
        item.validate()?;
        require_actor(actor)?;
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "item create begin")?;
            let key = self.subject_key(&tx, &item.bank_id, &item.subject_id)?;
            let cipher = seal_dual(self.kms().as_ref(), &item.id, &key.slot, item)?;
            create_memory_item_tx(&tx, item, &cipher, &key.dek_ref, actor)?;
            if let Some(task_id) = task_id {
                let target = (item.bank_id.as_str(), item.id.as_str());
                crate::memtree_erasures::item_task::set_sqlite(&tx, target, task_id)?;
            }
            tx.commit().am("item create commit")?;
            Ok(())
        })
    }

    /// Ungated update of mutable fields (content halves, scores, provenance).
    pub(crate) fn update_memory_item_impl(
        &self,
        item: &MemoryItem,
        actor: &str,
    ) -> Result<(), AmError> {
        item.validate()?;
        require_actor(actor)?;
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "item update begin")?;
            let key = self.subject_key(&tx, &item.bank_id, &item.subject_id)?;
            let cipher = seal_dual(self.kms().as_ref(), &item.id, &key.slot, item)?;
            crate::item_update::update_memory_item_sqlite_tx(&tx, item, &cipher, actor)?;
            tx.commit().am("item update commit")?;
            Ok(())
        })
    }

    pub(crate) fn get_memory_item_impl(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<Option<MemoryItem>, AmError> {
        let row = self.with_conn(|conn| {
            conn.query_row(
                ITEM_COLUMNS_QUERY,
                params![item_id, bank_id],
                map_item_columns,
            )
            .optional()
            .am("memory item get")
            .and_then(|row| refuse_erased(conn, row))
        })?;
        map_item_row(self.kms().as_ref(), row)
    }

    /// Trait body: latest active (or `as_of`-point-in-time) item row by
    /// subject id — the single-slot canonical read primitive. A discarded row
    /// is passed over, as is one an erasure of another subject left without
    /// content, and neither a distilled unit nor a row written in place of one
    /// is the answer.
    pub(crate) fn get_item_by_subject_impl(
        &self,
        bank_id: &str,
        subject_id: &str,
        as_of: Option<&str>,
    ) -> Result<Option<MemoryItem>, AmError> {
        let (filter, arg): (&str, Option<&str>) = match as_of {
            Some(at) => (
                "tx_from <= ?3 AND (tx_until IS NULL OR tx_until > ?3)",
                Some(at),
            ),
            None => ("tx_until IS NULL", None),
        };
        let sql = format!(
            "{ITEM_COLUMNS_SELECT} WHERE bank_id = ?1 AND subject_id = ?2 AND {filter}
             AND discarded_at IS NULL AND COALESCE(source_ref, '') NOT IN ('{HUB_DISTILLED}', '{HUB_DISTILLED_CORRECTION}')
             AND (COALESCE(content_ciphertext, '') <> '' OR {SUBJECT_ERASED})
             ORDER BY tx_from DESC, id DESC LIMIT 1"
        );
        let row = self.with_conn(|conn| {
            match arg {
                Some(at) => {
                    conn.query_row(&sql, params![bank_id, subject_id, at], map_item_columns)
                }
                None => conn.query_row(&sql, params![bank_id, subject_id], map_item_columns),
            }
            .optional()
            .am("item by subject get")
            .and_then(|row| refuse_erased(conn, row))
        })?;
        map_item_row(self.kms().as_ref(), row)
    }

    pub(crate) fn get_snapshot_impl(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<Option<Value>, AmError> {
        match self.get_memory_item_impl(bank_id, item_id)? {
            None => Ok(None),
            Some(item) => match item.snapshot {
                Some(v) => Ok(Some(v)),
                None => Err(snapshot_missing()),
            },
        }
    }

    pub(crate) fn get_gist_impl(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<Option<String>, AmError> {
        match self.get_memory_item_impl(bank_id, item_id)? {
            None => Ok(None),
            Some(item) => match item.gist {
                Some(v) => Ok(Some(v)),
                None => Err(gist_missing()),
            },
        }
    }
}

#[cfg(test)]
#[path = "sqlite_memory_tests.rs"]
mod sqlite_memory_tests;
