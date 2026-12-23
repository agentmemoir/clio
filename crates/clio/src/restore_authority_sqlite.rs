// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading subject references out of the SQLite
//! payload and key store an archive carries, and for turning them into
//! membership facts.
//!
//! ## Owns
//! - `classify_sqlite_payload`, `classify_key_store`, and `live_key_hashes`
//! - `plain_content_facts`, which marks a subject whose content a dead-letter
//!   envelope carries in plaintext as `MemberFacts::PlainContent` (the
//!   Postgres dump read uses it too)
//! - The read-only SQLite column reader `sqlite_column`, `sqlite_column_where`,
//!   `column_present`, and `column_exists`
//!
//! ## Does not own
//! - The archive's classification as a whole (`restore_authority` owns that)
//! - The Postgres dump-table reads (`restore_authority_dump` owns those)
//!
//! ## Boundary
//!
//! Changes to how a SQLite payload or key store names its subjects should
//! normally require changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the SQLite side of one archive.

use super::{
    ClassifyRefusal, KEY_COLUMN, KEY_SLOTS_TABLE, SUBJECT_ID_COLUMN, TOMBSTONE_HASH_COLUMN,
    TOMBSTONE_TABLE, facts_from_hashes,
};
use clio_backup::ExtractedMember;
use clio_compliance::MemberFacts;
use clio_store::{STORE_BUSY_TIMEOUT, sha256_hex};
use clio_types::{AmError, ErrorCode};
use std::collections::BTreeSet;
use std::path::Path;

/// Classify a SQLite payload: its tombstones and every table's subject ids.
///
/// An item row keeps its subject link after the subject's key was destroyed,
/// so the item's subject id is a presence the archive carries. The same holds
/// for every other table with a subject column (beliefs, task and failure
/// records), so every table that carries one is read, not a named list: a
/// table this classifier did not name would otherwise prove no subject at all.
/// A stored sync copy has no subject column but can carry a subject's content in
/// plaintext or under the sync key, so its owners are read from the dead-letter
/// envelope itself and from the owner either table records.
pub(super) fn classify_sqlite_payload(
    salt: &[u8],
    payload: &Path,
    live: &BTreeSet<String>,
    keys_present: bool,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let mut hashes = BTreeSet::new();
    for hash in sqlite_column(payload, TOMBSTONE_TABLE, TOMBSTONE_HASH_COLUMN)? {
        if !hash.is_empty() {
            hashes.insert(hash);
        }
    }
    for table in subject_tables(payload)? {
        for id in sqlite_column(payload, &table, SUBJECT_ID_COLUMN)? {
            hashes.insert(sha256_hex(salt, &id));
        }
    }
    let mut facts = facts_from_hashes(hashes, live, keys_present);
    let mut owners = sqlite_column(payload, DEAD_LETTER_TABLE, OWNER_COLUMN)?;
    owners.extend(sqlite_column(payload, JOURNAL_TABLE, OWNER_COLUMN)?);
    facts.extend(plain_content_facts(
        salt,
        sqlite_column(payload, DEAD_LETTER_TABLE, ENVELOPE_COLUMN)?,
        owners,
    ));
    Ok(facts)
}

/// The sync journal table, whose rows can carry a subject's content under the
/// sync key.
pub(super) const JOURNAL_TABLE: &str = "sync_mutations";

/// The column of both sync tables that records whose content a row holds. An
/// archive of an earlier release has none.
pub(super) const OWNER_COLUMN: &str = "copy_owner";

/// The sync quarantine table, whose envelopes can carry a subject's content in
/// plaintext with no subject column.
pub(super) const DEAD_LETTER_TABLE: &str = "sync_dead_letter";

/// The dead-letter column holding the whole quarantined mutation.
pub(super) const ENVELOPE_COLUMN: &str = "envelope_json";

/// One [`MemberFacts::PlainContent`] per distinct subject that owns a stored
/// sync copy, by the rules the erasure blanks with: the plaintext content of a
/// dead-letter envelope ([`clio_store::dead_letter_subjects`]) and the owner a
/// row records ([`clio_store::CopyOwner`]).
pub(super) fn plain_content_facts(
    salt: &[u8],
    envelopes: Vec<String>,
    owners: Vec<String>,
) -> Vec<MemberFacts> {
    let owned = owners
        .into_iter()
        .filter_map(|owner| clio_store::CopyOwner::decode(Some(&owner)))
        .flat_map(|owner| owner.subjects);
    envelopes
        .into_iter()
        .flat_map(|envelope| clio_store::dead_letter_subjects(&envelope))
        .chain(owned)
        .map(|subject| sha256_hex(salt, &subject))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|subject_hash| MemberFacts::PlainContent { subject_hash })
        .collect()
}

/// Every table in the SQLite database at `path` that has a subject column.
fn subject_tables(path: &Path) -> Result<Vec<String>, ClassifyRefusal> {
    // Reading every table's columns connects the store's vector virtual table,
    // and a restore runs this before any store open has registered its module.
    clio_store::register_vector_backend()?;
    let connection = open_member(path, "sqlite_master")?;
    connection
        .busy_timeout(STORE_BUSY_TIMEOUT)
        .map_err(|error| sqlite_error(path, "sqlite_master", &error))?;
    connection
        .execute_batch("PRAGMA query_only = ON")
        .map_err(|error| sqlite_error(path, "sqlite_master", &error))?;
    let mut statement = connection
        .prepare(
            "SELECT m.name FROM sqlite_master AS m, pragma_table_info(m.name) AS c \
             WHERE m.type = 'table' AND c.name = ?1 COLLATE NOCASE ORDER BY m.name",
        )
        .map_err(|error| sqlite_error(path, "sqlite_master", &error))?;
    let rows = statement
        .query_map([SUBJECT_ID_COLUMN], |row| row.get::<_, String>(0))
        .map_err(|error| sqlite_error(path, "sqlite_master", &error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| sqlite_error(path, "sqlite_master", &error))
}

/// The subjects whose key slot in the archive's key store still carries a
/// usable key, as deployment-wide subject hashes.
///
/// A slot whose key column is unreadable is treated as live, so an archive that
/// cannot be shown to have destroyed the key fails closed. A key member that
/// does not carry the slot table this build reads cannot be classified at all,
/// so it refuses rather than yielding an empty live set.
pub(super) fn live_key_hashes(
    salt: &[u8],
    key: Option<&ExtractedMember>,
) -> Result<BTreeSet<String>, ClassifyRefusal> {
    let Some(key) = key else {
        return Ok(BTreeSet::new());
    };
    let path = key.file.path();
    if !column_present(path, KEY_SLOTS_TABLE, SUBJECT_ID_COLUMN)? {
        return Err(ClassifyRefusal::KeyStoreUnreadable);
    }
    let ids = if column_present(path, KEY_SLOTS_TABLE, KEY_COLUMN)? {
        sqlite_column_where(
            path,
            KEY_SLOTS_TABLE,
            SUBJECT_ID_COLUMN,
            "key_b64 IS NOT NULL",
        )?
    } else {
        sqlite_column(path, KEY_SLOTS_TABLE, SUBJECT_ID_COLUMN)?
    };
    Ok(ids.into_iter().map(|id| sha256_hex(salt, &id)).collect())
}

/// Classify the archive's key member: one fact per key slot id.
pub(super) fn classify_key_store(
    salt: &[u8],
    key: Option<&ExtractedMember>,
    live: &BTreeSet<String>,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let Some(key) = key else {
        return Ok(vec![MemberFacts::None]);
    };
    let mut hashes = BTreeSet::new();
    for id in sqlite_column(key.file.path(), KEY_SLOTS_TABLE, SUBJECT_ID_COLUMN)? {
        hashes.insert(sha256_hex(salt, &id));
    }
    // The key member is present by definition here, so its slot facts are
    // classified against the usable-key set.
    Ok(facts_from_hashes(hashes, live, true))
}

/// Every value of `column` in `table`, read from the SQLite database at `path`.
///
/// A missing table or column yields no values: the store simply holds no such
/// record. A NULL value is skipped: it names no subject, which is what the
/// `COPY` text reader does with its `\N` marker. The member is opened
/// read-only through [`open_member`]: a freshly extracted member has no hot
/// journal to recover.
fn sqlite_column(path: &Path, table: &str, column: &str) -> Result<Vec<String>, ClassifyRefusal> {
    sqlite_column_where(path, table, column, "")
}

/// Every value of `column` in the rows of `table` matching `predicate`.
///
/// `predicate` is a constant SQL expression owned by this module; it never
/// carries caller input.
fn sqlite_column_where(
    path: &Path,
    table: &str,
    column: &str,
    predicate: &str,
) -> Result<Vec<String>, ClassifyRefusal> {
    let connection = open_member(path, table)?;
    connection
        .busy_timeout(STORE_BUSY_TIMEOUT)
        .map_err(|error| sqlite_error(path, table, &error))?;
    connection
        .execute_batch("PRAGMA query_only = ON")
        .map_err(|error| sqlite_error(path, table, &error))?;
    if !column_exists(&connection, table, column)
        .map_err(|error| sqlite_error(path, table, &error))?
    {
        return Ok(Vec::new());
    }
    // The table name can come from the archive itself, so it is quoted as an
    // identifier and can never become SQL.
    let quoted = format!("\"{}\"", table.replace('"', "\"\""));
    let sql = if predicate.is_empty() {
        format!("SELECT {column} FROM {quoted}")
    } else {
        format!("SELECT {column} FROM {quoted} WHERE {predicate}")
    };
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| sqlite_error(path, table, &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .map_err(|error| sqlite_error(path, table, &error))?;
    let mut values = Vec::new();
    for row in rows {
        if let Some(value) = row.map_err(|error| sqlite_error(path, table, &error))? {
            values.push(value);
        }
    }
    Ok(values)
}

/// Whether `table` holds a column named `column` in the database at `path`.
fn column_present(path: &Path, table: &str, column: &str) -> Result<bool, ClassifyRefusal> {
    let connection = open_member(path, table)?;
    connection
        .busy_timeout(STORE_BUSY_TIMEOUT)
        .map_err(|error| sqlite_error(path, table, &error))?;
    connection
        .execute_batch("PRAGMA query_only = ON")
        .map_err(|error| sqlite_error(path, table, &error))?;
    column_exists(&connection, table, column).map_err(|error| sqlite_error(path, table, &error))
}

/// Open an extracted member read-only, refusing a link at its name.
///
/// The member sits in the classification's owner-only scratch directory, whose
/// path is resolved when it is made. `SQLITE_OPEN_NOFOLLOW` makes SQLite refuse
/// a link in the path instead of reading what it points at, and the read-only
/// open neither creates a missing member nor writes to one. The Windows VFS
/// does not enforce that flag, so the member is first opened as the entry at
/// its name, a link there is refused, and that handle, which shares no delete
/// access, is held until SQLite has opened the same entry.
fn open_member(path: &Path, table: &str) -> Result<rusqlite::Connection, ClassifyRefusal> {
    use rusqlite::OpenFlags;
    let held = clio_config::open_read_no_follow(path)
        .map_err(|error| super::io_error("opening a member", path, &error))?;
    let connection = rusqlite::Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| sqlite_error(path, table, &error));
    drop(held);
    connection
}

/// Whether `table` holds a column named `column`.
fn column_exists(
    connection: &rusqlite::Connection,
    table: &str,
    column: &str,
) -> Result<bool, rusqlite::Error> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2 COLLATE NOCASE",
        rusqlite::params![table, column],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

#[cfg(test)]
#[path = "restore_authority_sqlite_tests.rs"]
mod restore_authority_sqlite_tests;

/// The refusal for a SQLite read failure, naming the table it was reading.
fn sqlite_error(path: &Path, table: &str, error: &rusqlite::Error) -> ClassifyRefusal {
    ClassifyRefusal::Io(AmError::new(
        ErrorCode::Internal,
        format!("reading table {table:?} from {}: {error}", path.display()),
    ))
}
