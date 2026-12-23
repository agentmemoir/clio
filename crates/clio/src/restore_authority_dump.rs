// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the dump meta of a Postgres archive
//! and for turning the subject columns of its dump tables into membership facts.
//!
//! ## Owns
//! - `read_dump_meta`, `table_named`, and `classify_dump_table`
//!
//! ## Does not own
//! - The archive's classification as a whole (`restore_authority` owns that)
//! - The COPY text reader (`restore_authority_copy` owns that)
//! - The SQLite payload and key-store reads (`restore_authority_sqlite` owns
//!   those)
//!
//! ## Boundary
//!
//! Changes to how a Postgres dump table names its subjects should normally
//! require changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the Postgres side of one archive.

use super::restore_authority_sqlite::{
    DEAD_LETTER_TABLE, ENVELOPE_COLUMN, JOURNAL_TABLE, OWNER_COLUMN, plain_content_facts,
};
use super::{
    ClassifyRefusal, ITEMS_TABLE, SUBJECT_ID_COLUMN, SUBJECT_KEYS_TABLE, TOMBSTONE_HASH_COLUMN,
    TOMBSTONE_TABLE, facts_from_hashes, read_member,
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

/// Classify one Postgres dump table member from its `COPY` text.
///
/// The tombstone table carries subject hashes. Every table with a subject
/// column carries subject ids: the subject-key and item tables, and every
/// other table that declares one (beliefs, task and failure records), because
/// those rows keep their subject link after the subject's key was destroyed, so
/// the archive names the subject. A table with neither proves no subject. The
/// subject-key or item table whose subject column is absent cannot be
/// classified, so the archive is refused rather than passing one whose
/// membership is unknown. The two sync tables have no subject column, so the
/// owners of their content are read from the owner column, which a dump of an
/// earlier release does not have, and from the plaintext dead-letter envelopes;
/// a dead-letter table without its envelope column is refused the same way.
pub(super) fn classify_dump_table(
    salt: &[u8],
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
    live: &BTreeSet<String>,
    keys_present: bool,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    if [DEAD_LETTER_TABLE, JOURNAL_TABLE].contains(&table.table.as_str()) {
        let envelopes = if table.table == DEAD_LETTER_TABLE {
            copy_values(table, extracted, ENVELOPE_COLUMN)?
        } else {
            Vec::new()
        };
        let owners = if declares(table, OWNER_COLUMN) {
            copy_values(table, extracted, OWNER_COLUMN)?
        } else {
            Vec::new()
        };
        let facts = plain_content_facts(salt, envelopes, owners);
        return Ok(if facts.is_empty() {
            vec![MemberFacts::None]
        } else {
            facts
        });
    }
    let column = match table.table.as_str() {
        TOMBSTONE_TABLE => Some((TOMBSTONE_HASH_COLUMN, false)),
        SUBJECT_KEYS_TABLE | ITEMS_TABLE => Some((SUBJECT_ID_COLUMN, true)),
        _ if declares(table, SUBJECT_ID_COLUMN) => Some((SUBJECT_ID_COLUMN, true)),
        _ => None,
    };
    let Some((column, hash_the_id)) = column else {
        return Ok(vec![MemberFacts::None]);
    };
    let mut hashes = BTreeSet::new();
    for value in copy_values(table, extracted, column)? {
        if hash_the_id {
            hashes.insert(sha256_hex(salt, &value));
        } else {
            hashes.insert(value);
        }
    }
    Ok(facts_from_hashes(hashes, live, keys_present))
}

/// Whether the dump table has a column named `column`.
fn declares(table: &clio_backup::dump_meta::DumpTable, column: &str) -> bool {
    table
        .columns
        .iter()
        .any(|entry| entry.name.eq_ignore_ascii_case(column))
}

/// Every value of `column` in one dump table member's `COPY` text. A table
/// that does not declare the column, or whose member is missing, is refused.
fn copy_values(
    table: &clio_backup::dump_meta::DumpTable,
    extracted: &ExtractedArchive,
    column: &str,
) -> Result<Vec<String>, ClassifyRefusal> {
    let Some(index) = table
        .columns
        .iter()
        .position(|entry| entry.name.eq_ignore_ascii_case(column))
    else {
        return Err(ClassifyRefusal::UnknownMember(table.member.clone()));
    };
    let Some(member) = extracted
        .dump_tables
        .iter()
        .find(|member| member.member == table.member)
    else {
        return Err(ClassifyRefusal::UnknownMember(table.member.clone()));
    };
    let file = member.file.open()?;
    super::restore_authority_copy::copy_column(std::io::BufReader::new(file), index)
}

#[cfg(test)]
#[path = "restore_authority_dump_tests.rs"]
mod restore_authority_dump_tests;
