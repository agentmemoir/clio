// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the named Postgres objects the bootstrap
//! declares: the triggers, indexes and foreign keys that an open must find in
//! place before it can skip the bootstrap DDL.
//!
//! ## Owns
//! - The declared index and trigger names, read from the migrate DDL text
//! - The declared foreign keys, with their target and cascade rule
//! - Probing whether every declared object exists in the current schema
//! - Restoring a missing foreign key, or refusing when existing rows block it
//!
//! ## Does not own
//! - The DDL that creates tables, indexes and triggers (`migrate`, `vector_ddl`,
//!   `bank_registration`)
//! - The bootstrap completion stamp and when a pass runs (`postgres_bootstrap`)
//!
//! ## Boundary
//!
//! Changes to an object the bootstrap declares should normally require changes
//! here. Changes to when a pass runs should not.
//!
//! Keep this module focused on the declared database objects.

use crate::bank_registration::BANK_SCOPED_TABLES;
use crate::embedding_space::{EmbeddingSpace, IndexMode};
use crate::migrate::{IntoAmError, SQL_COMPLIANCE_SLOTS, SQL_CORE, SQL_VECTORS_POSTGRES};
use clio_types::{AmError, ErrorCode};
use postgres::Client;
use std::collections::HashSet;

/// The item embedding index declared by `vector_ddl` for every width.
const ITEM_EMBEDDINGS_BANK_INDEX: &str = "item_embeddings_bank_id_inx";

/// The HNSW index on `item_embeddings`, declared for every width that is not exact scan.
const VECTOR_HNSW_INDEX: &str = "item_embeddings_embedding_hnsw_inx";

/// A foreign key the bootstrap declares. Every target column is `id`.
pub(crate) struct ForeignKey {
    table: &'static str,
    column: &'static str,
    target: &'static str,
    cascade: bool,
}

/// Every foreign key the bootstrap declares, in creation order.
pub(crate) const DECLARED_FOREIGN_KEYS: &[ForeignKey] = &[
    ForeignKey {
        table: "triples",
        column: "item_id",
        target: "items",
        cascade: false,
    },
    ForeignKey {
        table: "task_records",
        column: "item_id",
        target: "items",
        cascade: false,
    },
    ForeignKey {
        table: "failure_records",
        column: "item_id",
        target: "items",
        cascade: false,
    },
    ForeignKey {
        table: "belief_confidence_entries",
        column: "belief_id",
        target: "beliefs",
        cascade: false,
    },
    ForeignKey {
        table: "failures",
        column: "task_id",
        target: "tasks",
        cascade: false,
    },
    ForeignKey {
        table: "item_embeddings",
        column: "item_id",
        target: "items",
        cascade: true,
    },
];

impl ForeignKey {
    /// Postgres's default name for a column-level reference, so an existing constraint matches.
    pub(crate) fn name(&self) -> String {
        format!("{}_{}_fkey", self.table, self.column)
    }

    fn add_sql(&self) -> String {
        let cascade = if self.cascade {
            " ON DELETE CASCADE"
        } else {
            ""
        };
        format!(
            "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} (id){cascade}",
            self.table,
            self.name(),
            self.column,
            self.target
        )
    }
}

/// The migrate DDL text the bootstrap runs.
const MIGRATE_SQL: [&str; 3] = [SQL_CORE, SQL_VECTORS_POSTGRES, SQL_COMPLIANCE_SLOTS];

/// The names `sql` declares after `CREATE` (or `CREATE UNIQUE`) and `keyword`, comments skipped.
fn declared_names(sql: &str, keyword: &str) -> Vec<String> {
    let words: Vec<&str> = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or_default())
        .flat_map(str::split_whitespace)
        .collect();
    let mut names = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let created = at > 0
            && (words[at - 1].eq_ignore_ascii_case("CREATE")
                || words[at - 1].eq_ignore_ascii_case("UNIQUE"));
        if !created || !word.eq_ignore_ascii_case(keyword) {
            continue;
        }
        if let Some(name) = words[at + 1..].iter().find(|word| {
            !["IF", "NOT", "EXISTS"]
                .iter()
                .any(|skip| word.eq_ignore_ascii_case(skip))
        }) {
            names.push((*name).to_owned());
        }
    }
    names
}

/// Index names the bootstrap declares for a space: those the migrate DDL names,
/// the item embedding index, and the HNSW index when the width uses one.
pub(crate) fn declared_index_names(space: &EmbeddingSpace) -> Vec<String> {
    let mut names: Vec<String> = MIGRATE_SQL
        .iter()
        .flat_map(|sql| declared_names(sql, "INDEX"))
        .collect();
    names.push(ITEM_EMBEDDINGS_BANK_INDEX.to_owned());
    if space.index_mode() != IndexMode::ExactScan {
        names.push(VECTOR_HNSW_INDEX.to_owned());
    }
    names
}

/// Trigger names the bootstrap declares: those the migrate DDL names, one
/// bank registration trigger per bank-scoped table, and one store gate trigger
/// per gated table.
pub(crate) fn declared_trigger_names() -> Vec<String> {
    let mut names: Vec<String> = MIGRATE_SQL
        .iter()
        .flat_map(|sql| declared_names(sql, "TRIGGER"))
        .collect();
    names.extend(
        BANK_SCOPED_TABLES
            .iter()
            .map(|table| format!("clio_register_bank_{table}")),
    );
    names.extend(crate::store_gate::tables().map(crate::store_gate::trigger_name));
    names
}

const INDEX_CATALOG: &str = "SELECT indexname FROM pg_indexes WHERE schemaname = current_schema()";
const TRIGGER_CATALOG: &str = "SELECT t.tgname FROM pg_trigger t
     JOIN pg_class c ON c.oid = t.tgrelid
     JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE NOT t.tgisinternal AND n.nspname = current_schema()";
const FOREIGN_KEY_CATALOG: &str = "SELECT c.relname, k.conname FROM pg_constraint k
     JOIN pg_class c ON c.oid = k.conrelid
     JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE k.contype = 'f' AND n.nspname = current_schema()";

/// Names one catalog query returns, as text.
fn catalog_names(client: &mut Client, sql: &str) -> Result<HashSet<String>, AmError> {
    client
        .query(sql, &[])
        .am("postgres bootstrap object catalog read")?
        .iter()
        .map(|row| {
            row.try_get::<_, String>(0)
                .am("postgres bootstrap object catalog read")
        })
        .collect()
}

/// (table, constraint) pairs from the foreign-key catalog query.
fn foreign_key_pairs(client: &mut Client) -> Result<HashSet<(String, String)>, AmError> {
    let rows = client
        .query(FOREIGN_KEY_CATALOG, &[])
        .am("postgres bootstrap foreign key catalog read")?;
    Ok(rows
        .iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, String>(1)))
        .collect())
}

/// True when every declared trigger, index and foreign key exists in the current schema.
pub(crate) fn declared_objects_present(
    client: &mut Client,
    space: &EmbeddingSpace,
) -> Result<bool, AmError> {
    let indexes = catalog_names(client, INDEX_CATALOG)?;
    let triggers = catalog_names(client, TRIGGER_CATALOG)?;
    let keys = foreign_key_pairs(client)?;
    let indexes_present = declared_index_names(space)
        .iter()
        .all(|name| indexes.contains(name));
    let triggers_present = declared_trigger_names()
        .iter()
        .all(|name| triggers.contains(name));
    let keys_present = DECLARED_FOREIGN_KEYS
        .iter()
        .all(|fk| keys.contains(&(fk.table.to_owned(), fk.name())));
    Ok(indexes_present && triggers_present && keys_present)
}

/// Add each declared foreign key that is missing.
///
/// A key over a row that references nothing fails, and the open refuses with
/// the constraint named. No row is deleted.
pub(crate) fn restore_foreign_keys(client: &mut Client) -> Result<(), AmError> {
    let present = foreign_key_pairs(client)?;
    for fk in DECLARED_FOREIGN_KEYS {
        if present.contains(&(fk.table.to_owned(), fk.name())) {
            continue;
        }
        client.batch_execute(&fk.add_sql()).map_err(|error| {
            AmError::new(
                ErrorCode::ConfigCorrupt,
                format!(
                    "postgres foreign key {} on {} cannot be restored ({error}): \
                     rows in {} reference no {} row. Repair those rows and open again; \
                     no row was deleted.",
                    fk.name(),
                    fk.table,
                    fk.table,
                    fk.target
                ),
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "postgres_bootstrap_objects_tests.rs"]
mod postgres_bootstrap_objects_tests;
