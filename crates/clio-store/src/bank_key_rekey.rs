// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the open-time rekey of bank-scoped content.
//! An earlier build sealed persona records and MemTree summary gists under
//! the key slot the bank id names, which a data subject with the same id
//! shares. This pass opens each such value and seals it again under the
//! bank's own slot (`crate::bank_slot`).
//!
//! ## Owns
//! - The list of bank-sealed columns and how each column binds its row id
//! - The rekey pass for SQLite and Postgres
//!
//! ## Does not own
//! - The seal helpers and row ids (`persona_store`, `memtree_seal`)
//! - Key custody (`dek`)
//!
//! ## Boundary
//!
//! Changes to which columns hold bank-sealed content should normally require
//! changes here. Changes to the envelope shape should not.
//!
//! Keep this module focused on moving bank-sealed content to the bank slot.
//!
//! The pass destroys no key: the bank id's slot can also be a data subject's
//! key, so it stays until that subject is erased. Each row is updated only
//! while it still holds the value the pass read, inside one transaction, so a
//! crash leaves every row readable under one of its two slots and the next
//! open finishes the work.

use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::migrate::IntoAmError;
use crate::persona_store::{preference_row_id, stable_row_id};
use clio_types::{AmError, BANK_KEY_SLOT_PREFIX, ErrorCode, bank_key_slot};
use zeroize::Zeroizing;

/// The envelope head of a value under this key store's bank slots, which the
/// scan binds as its one parameter. Before the key store has a tag, no value
/// is under a tagged slot, so the bare prefix stands in.
fn own_slot_head(kms: &dyn DekProvider) -> Result<String, AmError> {
    let prefix = kms.bank_slot_tag()?.map_or_else(
        || BANK_KEY_SLOT_PREFIX.to_owned(),
        |tag| bank_key_slot(&tag, ""),
    );
    Ok(format!("{{\"subject_id\":\"{prefix}"))
}

/// One column that holds content sealed under a bank's key.
struct Column {
    table: &'static str,
    name: &'static str,
    /// Field role in the envelope AAD.
    field: &'static str,
    /// Columns the row id is built from, after `id` and `bank_id`.
    parts: &'static str,
    /// The AAD row id from `id`, `bank_id`, and the `parts` values.
    row_id: fn(&[String]) -> String,
}

fn stable_row(v: &[String]) -> String {
    stable_row_id(&v[1], &v[2], &v[3], &v[0])
}

fn preference_row(v: &[String]) -> String {
    preference_row_id(&v[1], &v[2])
}

fn node_row(v: &[String]) -> String {
    v[0].clone()
}

const COLUMNS: [Column; 4] = [
    Column {
        table: "persona_stable_entries",
        name: "value_cipher",
        field: "persona.value",
        parts: "attr_key, valid_from",
        row_id: stable_row,
    },
    Column {
        table: "persona_stable_entries",
        name: "context_cipher",
        field: "persona.context",
        parts: "attr_key, valid_from",
        row_id: stable_row,
    },
    Column {
        table: "persona_preferences",
        name: "context_cipher",
        field: "persona.context",
        parts: "attr_key",
        row_id: preference_row,
    },
    Column {
        table: "memtree_nodes",
        name: "summary_gist",
        field: crate::memtree_seal::GIST_FIELD,
        parts: "",
        row_id: node_row,
    },
];

impl Column {
    /// Rows whose value may still be sealed under the bank id's slot. The
    /// envelope JSON starts with its slot name, so a row already under its own
    /// bank's slot (`head`, the bound [`own_slot_head`]) is skipped in SQL;
    /// the decision is made on the parsed envelope. The filter names the row's
    /// own bank, so a bank whose id starts with the prefix is still scanned.
    fn scan(&self, head: &str) -> String {
        let parts = if self.parts.is_empty() {
            String::new()
        } else {
            format!(", {}", self.parts)
        };
        format!(
            "SELECT {col}, id, bank_id{parts} FROM {table} \
             WHERE {col} IS NOT NULL \
             AND substr({col}, 1, length({head}) + length(bank_id) + 1) <> ({head} || bank_id || '\"')",
            col = self.name,
            table = self.table,
        )
    }

    fn update(&self, placeholders: [&str; 3]) -> String {
        let [new, id, old] = placeholders;
        format!(
            "UPDATE {table} SET {col} = {new} WHERE id = {id} AND {col} = {old}",
            col = self.name,
            table = self.table,
        )
    }

    /// The value sealed again under the bank's own slot, or `None` when the
    /// row is not sealed under its bank id's slot or cannot be opened.
    ///
    /// A row that cannot be opened (its key was destroyed, or it is damaged),
    /// or whose bank slot refuses a seal (a destroyed slot of the same name),
    /// is left as it is. A key store that cannot be read fails the pass.
    fn reseal(
        &self,
        kms: &dyn DekProvider,
        cipher: &str,
        values: &[String],
    ) -> Result<Option<String>, AmError> {
        let Ok(envelope) = CiphertextEnvelope::from_storage_string(cipher) else {
            return Ok(None);
        };
        let bank_id = &values[1];
        if envelope.subject_id != *bank_id {
            return Ok(None);
        }
        let row_id = (self.row_id)(values);
        let plain = match kms.decrypt(self.field, &row_id, &envelope) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if crate::is_unreadable_content(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let slot = crate::bank_slot::bank_slot(kms, bank_id)?;
        match kms.encrypt(self.field, &row_id, &slot, &plain) {
            Ok(sealed) => Ok(Some(sealed.to_storage_string())),
            Err(e) if crate::is_unreadable_content(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn count(n: u64) -> Result<usize, AmError> {
    usize::try_from(n).map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
}

/// Seal every bank-scoped value still under its bank id's slot again under
/// the bank's own slot, inside the caller's transaction. Returns the number of
/// values moved. A database with nothing to move runs one filtered read per
/// column and creates no key material.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn rekey_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let head = own_slot_head(kms)?;
    let mut moved = 0;
    for column in &COLUMNS {
        let rows: Vec<Vec<String>> = {
            let mut stmt = tx.prepare(&column.scan("?1")).am("bank rekey scan")?;
            let width = stmt.column_count();
            let mapped = stmt
                .query_map([&head], |r| (0..width).map(|i| r.get(i)).collect())
                .am("bank rekey scan")?;
            mapped.collect::<Result<_, _>>().am("bank rekey scan row")?
        };
        let update = column.update(["?1", "?2", "?3"]);
        for row in &rows {
            let (cipher, values) = row.split_first().expect("scan selects the column");
            if let Some(sealed) = column.reseal(kms, cipher, values)? {
                moved += tx
                    .execute(&update, rusqlite::params![sealed, values[0], cipher])
                    .am("bank rekey update")?;
            }
        }
    }
    Ok(moved)
}

/// The Postgres twin of [`rekey_sqlite`], in one transaction.
///
/// # Errors
/// Storage failures, or a key store that cannot be read or written.
pub(crate) fn rekey_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let head = own_slot_head(kms)?;
    let mut tx = client.transaction().am("bank rekey begin")?;
    let mut moved = 0;
    for column in &COLUMNS {
        let rows = tx
            .query(&column.scan("$1::text"), &[&head])
            .am("bank rekey scan")?;
        let update = column.update(["$1", "$2", "$3"]);
        for row in &rows {
            let cipher: String = row.get(0);
            let values: Vec<String> = (1..row.len()).map(|i| row.get(i)).collect();
            if let Some(sealed) = column.reseal(kms, &cipher, &values)? {
                moved += tx
                    .execute(&update, &[&sealed, &values[0], &cipher])
                    .am("bank rekey update")?;
            }
        }
    }
    tx.commit().am("bank rekey commit")?;
    count(moved)
}

#[cfg(test)]
#[path = "bank_key_rekey_tests.rs"]
mod bank_key_rekey_tests;

#[cfg(test)]
#[path = "bank_key_rekey_slot_tests.rs"]
mod bank_key_rekey_slot_tests;

#[cfg(test)]
#[path = "bank_key_rekey_pg_tests.rs"]
mod bank_key_rekey_pg_tests;
