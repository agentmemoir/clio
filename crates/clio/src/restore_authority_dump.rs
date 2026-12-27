// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the dump meta of a Postgres archive
//! and for turning the subject columns of its dump tables into membership facts.
//!
//! ## Owns
//! - `read_dump_meta`, `table_named`, `dump_slot_rows`,
//!   `classify_dump_table`, and `classify_dump_sealed`
//!
//! ## Does not own
//! - The archive's classification as a whole (`restore_authority` owns that)
//! - The COPY text reader (`restore_authority_copy` owns that)
//! - The slot a reference depends on (`restore_authority_slots` owns that)
//! - The SQLite payload and key-store reads (`restore_authority_sqlite` owns
//!   those)
//!
//! ## Boundary
//!
//! Changes to how a Postgres dump table names its subjects should normally
//! require changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the Postgres side of one archive.

use super::restore_authority_copy::{copy_rows, each_row};
use super::restore_authority_slots::{
    KeySlots, Rows, SEALED_COLUMNS, holds_content, sealed_slot, unowned_bank,
};
use super::restore_authority_sqlite::{
    CONTENT_COLUMN, DEAD_LETTER_TABLE, ENVELOPE_COLUMN, JOURNAL_TABLE, KIND_COLUMN, OWNER_COLUMN,
};
use super::{
    BANK_COLUMN, ClassifyRefusal, ITEMS_TABLE, SLOT_COLUMN, SUBJECT_BANK_KEYS_TABLE,
    SUBJECT_ID_COLUMN, SUBJECT_KEYS_TABLE, TOMBSTONE_HASH_COLUMN, TOMBSTONE_TABLE, read_member,
};
use clio_backup::{ExtractedArchive, StagedFile};
use clio_compliance::MemberFacts;
use clio_store::sha256_hex;
use std::collections::BTreeSet;

/// Parse the staged payload as a Postgres dump meta.
pub(super) fn read_dump_meta(
    payload: &StagedFile,
) -> Result<clio_backup::dump_meta::DumpMeta, ClassifyRefusal> {
    let bytes = read_member(payload)?;
    Ok(clio_backup::dump_meta::DumpMeta::from_json_bytes(&bytes)?)
}

/// The dump table the dump meta declares under `member`, if any.
pub(super) fn table_named<'a>(
    meta: &'a clio_backup::dump_meta::DumpMeta,
    member: &str,
) -> Option<&'a clio_backup::dump_meta::DumpTable> {
    meta.tables.iter().find(|table| table.member == member)
}

/// The `subject_bank_keys` rows of a dump: bank id, subject id, slot. A dump of
/// a release without the table has none.
pub(super) fn dump_slot_rows(
    meta: &clio_backup::dump_meta::DumpMeta,
    extracted: &ExtractedArchive,
) -> Result<Rows<3>, ClassifyRefusal> {
    meta.tables
        .iter()
        .find(|table| table.table == SUBJECT_BANK_KEYS_TABLE)
        .map_or_else(
            || Ok(Rows::new()),
            |table| {
                dump_rows(
                    table,
                    extracted,
                    [BANK_COLUMN, SUBJECT_ID_COLUMN, SLOT_COLUMN],
                )
            },
        )
}

/// Classify one Postgres dump table member from its `COPY` text.
///
/// The tombstone table carries subject hashes. Every table with a subject
/// column carries subject ids: the subject-key and item tables, and every
/// other table that declares one (beliefs, task and failure records), because
/// those rows keep their subject link after the subject's key was destroyed, so
/// the archive names the subject. The bank of a row decides the key slot the
/// reference depends on; a row without a bank depends on the shared slot. A
/// table with neither proves no subject. The subject-key or item table whose
/// subject column is absent cannot be classified, so the archive is refused
/// rather than passing one whose membership is unknown. The two sync tables
/// have no subject column, so the owners of their content are read from the
/// owner column, which a dump of an earlier release does not have, and from the
/// plaintext dead-letter envelopes; a dead-letter table without its envelope
/// column is refused the same way.
pub(super) fn classify_dump_table(
    salt: &[u8],
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
    slots: &KeySlots,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    if [DEAD_LETTER_TABLE, JOURNAL_TABLE].contains(&table.table.as_str()) {
        if table.table == DEAD_LETTER_TABLE {
            require(table, ENVELOPE_COLUMN)?;
        }
        let copies = dump_rows(
            table,
            extracted,
            [BANK_COLUMN, OWNER_COLUMN, ENVELOPE_COLUMN],
        )?;
        let mut facts = slots.plain_content_facts(salt, copies);
        if table.table == JOURNAL_TABLE {
            facts.extend(slots.unowned_facts(unowned_journal_banks(table, extracted)?));
        }
        return Ok(if facts.is_empty() {
            vec![MemberFacts::None]
        } else {
            facts
        });
    }
    let (column, hash_the_id) = match table.table.as_str() {
        TOMBSTONE_TABLE => (TOMBSTONE_HASH_COLUMN, false),
        SUBJECT_KEYS_TABLE | ITEMS_TABLE => (SUBJECT_ID_COLUMN, true),
        _ if position(table, SUBJECT_ID_COLUMN).is_some() => (SUBJECT_ID_COLUMN, true),
        _ => return Ok(vec![MemberFacts::None]),
    };
    require(table, column)?;
    let references = dump_rows(table, extracted, [BANK_COLUMN, column])?
        .into_iter()
        .filter_map(|[bank, value]| {
            let value = value?;
            let hash = if hash_the_id {
                sha256_hex(salt, &value)
            } else {
                value
            };
            Some((bank, hash))
        })
        .collect();
    Ok(slots.facts(references))
}

/// The facts of the sealed columns of one dump table, each read from the slot its
/// own envelope names ([`KeySlots::sealed_facts`]). A table without one gives none.
pub(super) fn classify_dump_sealed(
    salt: &[u8],
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
    slots: &KeySlots,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let mut sealed = Rows::new();
    for (_, column) in SEALED_COLUMNS
        .iter()
        .filter(|(name, _)| *name == table.table)
    {
        let columns = [BANK_COLUMN, SUBJECT_ID_COLUMN, column];
        let indexes = columns.map(|column| position(table, column));
        let member = open_table(table, extracted)?;
        each_row(member, indexes, |[bank, subject, value]| {
            sealed.insert([bank, subject, value.as_deref().and_then(sealed_slot)]);
        })?;
    }
    Ok(slots.sealed_facts(salt, sealed))
}

/// Where the dump table declares `column`, if it does.
fn position(table: &clio_backup::dump_meta::DumpTable, column: &str) -> Option<usize> {
    table
        .columns
        .iter()
        .position(|entry| entry.name.eq_ignore_ascii_case(column))
}

/// Refuse a dump table that does not declare `column`.
fn require(table: &clio_backup::dump_meta::DumpTable, column: &str) -> Result<(), ClassifyRefusal> {
    match position(table, column) {
        Some(_) => Ok(()),
        None => Err(ClassifyRefusal::UnknownMember(table.member.clone())),
    }
}

/// The distinct values of `columns` in one dump table member's `COPY` text. A
/// table whose member is missing is refused.
fn dump_rows<const N: usize>(
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
    columns: [&str; N],
) -> Result<Rows<N>, ClassifyRefusal> {
    let indexes = columns.map(|column| position(table, column));
    copy_rows(open_table(table, extracted)?, indexes)
}

/// The banks of the journal rows that hold content and record no owner.
fn unowned_journal_banks(
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
) -> Result<BTreeSet<String>, ClassifyRefusal> {
    let columns = [BANK_COLUMN, OWNER_COLUMN, KIND_COLUMN, CONTENT_COLUMN];
    let indexes = columns.map(|column| position(table, column));
    let mut banks = BTreeSet::new();
    let member = open_table(table, extracted)?;
    each_row(member, indexes, |[bank, owner, kind, content]| {
        if content.is_some_and(|content| holds_content(&content)) {
            banks.extend(unowned_bank([bank, owner, kind]));
        }
    })?;
    Ok(banks)
}

/// The `COPY` text of one dump table. A table whose member is missing is refused.
fn open_table(
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
) -> Result<std::io::BufReader<std::fs::File>, ClassifyRefusal> {
    let member = extracted
        .dump_tables
        .iter()
        .find(|member| member.member == table.member)
        .ok_or_else(|| ClassifyRefusal::UnknownMember(table.member.clone()))?;
    Ok(std::io::BufReader::new(member.file.open()?))
}

#[cfg(test)]
#[path = "restore_authority_dump_tests.rs"]
mod restore_authority_dump_tests;
