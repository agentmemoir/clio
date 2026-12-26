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
//! - `sqlite_slot_rows`, `classify_sqlite_payload`, `classify_key_store`, and
//!   `live_key_hashes`
//! - The bank-slot tag a key store records, and whether a payload carries the
//!   `subject_bank_keys` table
//! - The read-only SQLite reader `sqlite_rows`, `column_present`, and
//!   `column_exists`
//!
//! ## Does not own
//! - The archive's classification as a whole (`restore_authority` owns that)
//! - The Postgres dump-table reads (`restore_authority_dump` owns those)
//! - The slot a reference depends on (`restore_authority_slots` owns that)
//!
//! ## Boundary
//!
//! Changes to how a SQLite payload or key store names its subjects should
//! normally require changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the SQLite side of one archive.

use super::restore_authority_slots::{KeySlots, Rows, unowned_bank};
use super::{
    BANK_COLUMN, ClassifyRefusal, KEY_COLUMN, KEY_SLOTS_TABLE, SLOT_COLUMN,
    SUBJECT_BANK_KEYS_TABLE, SUBJECT_ID_COLUMN, TOMBSTONE_HASH_COLUMN, TOMBSTONE_TABLE,
};
use clio_backup::ExtractedMember;
use clio_compliance::MemberFacts;
use clio_store::{STORE_BUSY_TIMEOUT, sha256_hex};
use clio_types::{AmError, ErrorCode, names_any_subject_bank_slot, names_subject_bank_slot};
use std::collections::BTreeSet;
use std::path::Path;

/// The `subject_bank_keys` rows of a payload: bank id, subject id, slot. A
/// payload of a release without the table has none.
pub(super) fn sqlite_slot_rows(payload: &Path) -> Result<Rows<3>, ClassifyRefusal> {
    sqlite_rows(
        payload,
        SUBJECT_BANK_KEYS_TABLE,
        [BANK_COLUMN, SUBJECT_ID_COLUMN, SLOT_COLUMN],
        "",
    )
}

/// Classify a SQLite payload: its tombstones and every table's subject ids.
///
/// An item row keeps its subject link after the subject's key was destroyed,
/// so the item's subject id is a presence the archive carries. The same holds
/// for every other table with a subject column (beliefs, task and failure
/// records), so every table that carries one is read, not a named list: a
/// table this classifier did not name would otherwise prove no subject at all.
/// The bank of a row decides the key slot the reference depends on; a row
/// without a bank depends on the shared slot. A stored sync copy has no subject
/// column but can carry a subject's content in plaintext or under the sync key,
/// so its owners are read from the dead-letter envelope itself and from the
/// owner either table records.
pub(super) fn classify_sqlite_payload(
    salt: &[u8],
    payload: &Path,
    slots: &KeySlots,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let mut references = BTreeSet::new();
    let tombstones = [BANK_COLUMN, TOMBSTONE_HASH_COLUMN];
    for [bank, hash] in sqlite_rows(payload, TOMBSTONE_TABLE, tombstones, "")? {
        if let Some(hash) = hash.filter(|hash| !hash.is_empty()) {
            references.insert((bank, hash));
        }
    }
    for table in subject_tables(payload)? {
        for [bank, id] in sqlite_rows(payload, &table, [BANK_COLUMN, SUBJECT_ID_COLUMN], "")? {
            if let Some(id) = id {
                references.insert((bank, sha256_hex(salt, &id)));
            }
        }
    }
    let mut facts = slots.facts(references);
    for table in [DEAD_LETTER_TABLE, JOURNAL_TABLE] {
        let copies = [BANK_COLUMN, OWNER_COLUMN, ENVELOPE_COLUMN];
        facts.extend(slots.plain_content_facts(salt, sqlite_rows(payload, table, copies, "")?));
    }
    let content = format!("{CONTENT_COLUMN} <> '{}'", clio_store::ERASED_SYNC_PAYLOAD);
    let journal = [BANK_COLUMN, OWNER_COLUMN, KIND_COLUMN];
    let journal = sqlite_rows(payload, JOURNAL_TABLE, journal, &content)?;
    facts.extend(slots.unowned_facts(journal.into_iter().filter_map(unowned_bank).collect()));
    Ok(facts)
}

/// The sync journal table, whose rows can carry a subject's content under the
/// sync key.
pub(super) const JOURNAL_TABLE: &str = "sync_mutations";

/// The column of both sync tables that records whose content a row holds. An
/// archive of an earlier release has none.
pub(super) const OWNER_COLUMN: &str = "copy_owner";

/// The journal column that names what a change is about.
pub(super) const KIND_COLUMN: &str = "entity_kind";

/// The journal column holding the content of a change.
pub(super) const CONTENT_COLUMN: &str = "content_sealed";

/// The sync quarantine table, whose envelopes can carry a subject's content in
/// plaintext with no subject column.
pub(super) const DEAD_LETTER_TABLE: &str = "sync_dead_letter";

/// The dead-letter column holding the whole quarantined mutation.
pub(super) const ENVELOPE_COLUMN: &str = "envelope_json";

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

/// The key slots of the archive's key store that still carry a usable key, by
/// the salted hash of their name, or `None` when the archive carries no key
/// member.
///
/// A slot whose key column is unreadable is treated as live, so an archive that
/// cannot be shown to have destroyed the key fails closed. A key member that
/// does not carry the slot table this build reads cannot be classified at all,
/// so it refuses rather than yielding an empty live set.
pub(super) fn live_key_hashes(
    salt: &[u8],
    key: Option<&ExtractedMember>,
) -> Result<Option<BTreeSet<String>>, ClassifyRefusal> {
    let Some(key) = key else {
        return Ok(None);
    };
    let path = key.file.path();
    if !column_present(path, KEY_SLOTS_TABLE, SUBJECT_ID_COLUMN)? {
        return Err(ClassifyRefusal::KeyStoreUnreadable);
    }
    let usable = if column_present(path, KEY_SLOTS_TABLE, KEY_COLUMN)? {
        "key_b64 IS NOT NULL"
    } else {
        ""
    };
    let ids = sqlite_rows(path, KEY_SLOTS_TABLE, [SUBJECT_ID_COLUMN], usable)?;
    Ok(Some(
        ids.into_iter()
            .flatten()
            .flatten()
            .map(|id| sha256_hex(salt, &id))
            .collect(),
    ))
}

/// The bank-slot tag of the archive's key store, or `None` when the archive
/// carries no key member or its key store records none. The tag names the
/// slots of a bank and subject that the key store itself made.
pub(super) fn key_store_tag(
    key: Option<&ExtractedMember>,
) -> Result<Option<String>, ClassifyRefusal> {
    let Some(key) = key else {
        return Ok(None);
    };
    Ok(
        sqlite_rows(key.file.path(), "meta", ["value"], "key = 'bank_slot_tag'")?
            .into_iter()
            .flatten()
            .flatten()
            .next(),
    )
}

/// Whether the payload carries the `subject_bank_keys` table, the marker of a
/// store whose writes refuse every id with the shape of a pair slot name.
pub(super) fn sqlite_has_slot_table(payload: &Path) -> Result<bool, ClassifyRefusal> {
    column_present(payload, SUBJECT_BANK_KEYS_TABLE, SLOT_COLUMN)
}

/// Classify the archive's key member: the facts of every key slot.
///
/// A slot that a `subject_bank_keys` row names belongs to the bank and subject
/// of that row. A slot whose name this key store made for a bank and subject,
/// with no row, cannot be tied to a denial, so it is [`MemberFacts::Unknown`].
/// The name must carry the store's own random tag, because a released store
/// may hold a subject whose id only looks like such a name; a store whose
/// writes refuse every id of that shape cannot have recorded one as a subject
/// either, so a name of that shape under any tag is refused the same way when
/// the archive carries the `subject_bank_keys` table. Every other slot is the
/// shared slot of the subject it is named by.
pub(super) fn classify_key_store(
    salt: &[u8],
    key: Option<&ExtractedMember>,
    tag: Option<&str>,
    has_slot_table: bool,
    slots: &KeySlots,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let Some(key) = key else {
        return Ok(vec![MemberFacts::None]);
    };
    let path = key.file.path();
    let owners = slots.owners();
    let mut references = BTreeSet::new();
    let mut unknown = Vec::new();
    for id in sqlite_rows(path, KEY_SLOTS_TABLE, [SUBJECT_ID_COLUMN], "")?
        .into_iter()
        .flatten()
        .flatten()
    {
        let slot = sha256_hex(salt, &id);
        if let Some(pairs) = owners.get(slot.as_str()) {
            references.extend(pairs.iter().cloned());
        } else if (has_slot_table && names_any_subject_bank_slot(&id))
            || tag
                .as_ref()
                .is_some_and(|tag| names_subject_bank_slot(tag, &id))
        {
            unknown.push(MemberFacts::Unknown);
        } else {
            references.insert((None, slot));
        }
    }
    let mut facts = slots.facts(references);
    facts.extend(unknown);
    Ok(facts)
}

/// The distinct values of `columns` in the rows of `table` matching
/// `predicate`, read from the SQLite database at `path`.
///
/// A table with none of the columns, or a missing table, yields no rows: the
/// store simply holds no such record. A NULL value and a missing column both
/// read as `None`, which is what the `COPY` text reader does. The member is
/// opened read-only through [`open_member`]: a freshly extracted member has no
/// hot journal to recover.
///
/// `columns` and `predicate` are constant SQL owned by this module; they never
/// carry caller input. An empty `predicate` matches every row.
fn sqlite_rows<const N: usize>(
    path: &Path,
    table: &str,
    columns: [&str; N],
    predicate: &str,
) -> Result<Rows<N>, ClassifyRefusal> {
    let failed = |error: rusqlite::Error| sqlite_error(path, table, &error);
    let connection = open_member(path, table)?;
    connection
        .busy_timeout(STORE_BUSY_TIMEOUT)
        .map_err(failed)?;
    connection
        .execute_batch("PRAGMA query_only = ON")
        .map_err(failed)?;
    let mut selected = columns;
    for column in &mut selected {
        if !column_exists(&connection, table, column).map_err(failed)? {
            *column = "NULL";
        }
    }
    if selected.iter().all(|column| *column == "NULL") {
        return Ok(Rows::new());
    }
    // The table name can come from the archive itself, so it is quoted as an
    // identifier and can never become SQL.
    let quoted = format!("\"{}\"", table.replace('"', "\"\""));
    let filter = if predicate.is_empty() { "1" } else { predicate };
    let sql = format!(
        "SELECT {} FROM {quoted} WHERE {filter}",
        selected.join(", ")
    );
    let mut statement = connection.prepare(&sql).map_err(failed)?;
    let rows = statement
        .query_map([], |row| {
            let mut values = [const { None }; N];
            for (index, value) in values.iter_mut().enumerate() {
                *value = row.get(index)?;
            }
            Ok(values)
        })
        .map_err(failed)?;
    rows.collect::<Result<_, _>>().map_err(failed)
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

#[cfg(test)]
#[path = "restore_authority_sqlite_slot_name_tests.rs"]
mod restore_authority_sqlite_slot_name_tests;

/// The refusal for a SQLite read failure, naming the table it was reading.
fn sqlite_error(path: &Path, table: &str, error: &rusqlite::Error) -> ClassifyRefusal {
    ClassifyRefusal::Io(AmError::new(
        ErrorCode::Internal,
        format!("reading table {table:?} from {}: {error}", path.display()),
    ))
}
