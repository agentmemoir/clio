// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for finding the banks whose persona rows or attribute
//! values one archive holds. The rows name no subject, so the banks are the facts.
//!
//! ## Owns
//! - The read of those banks from a SQLite payload and from one Postgres dump table
//! - The fact each bank becomes
//!
//! ## Does not own
//! - Which rows hold such content (`clio_store::holds_bank_value`)
//! - Whether a fact refuses the archive (`clio_compliance::check_archive_authority`)
//!
//! ## Boundary
//!
//! Changes to how these banks are read from an archive should normally require
//! changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the banks of one archive.

use super::restore_authority_copy::each_row;
use super::restore_authority_dump::{open_table, position};
use super::restore_authority_sqlite::each_sqlite_row;
use super::{BANK_COLUMN, ClassifyRefusal};
use clio_backup::ExtractedArchive;
use clio_backup::dump_meta::DumpTable;
use clio_compliance::{MemberFacts, erased_bank_values_hash};
use clio_store::{BANK_VALUE_COLUMNS, holds_bank_value};
use std::collections::BTreeSet;
use std::path::Path;

/// The facts of the banks whose persona rows or attribute values the SQLite payload
/// at `payload` holds. A payload of a release without one of the tables has none in it.
pub(super) fn sqlite_bank_values(
    salt: &[u8],
    payload: &Path,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let mut banks = BTreeSet::new();
    for (table, columns) in BANK_VALUE_COLUMNS {
        let columns = with_bank(columns);
        each_sqlite_row(payload, table, columns, "", |row| {
            banks.extend(value_bank(table, row));
        })?;
    }
    Ok(facts(salt, &banks))
}

/// As [`sqlite_bank_values`], for one table of a Postgres dump.
pub(super) fn dump_bank_values(
    salt: &[u8],
    table: &DumpTable,
    extracted: &ExtractedArchive,
) -> Result<Vec<MemberFacts>, ClassifyRefusal> {
    let mut banks = BTreeSet::new();
    for (name, columns) in BANK_VALUE_COLUMNS {
        if name == table.table {
            let indexes = with_bank(columns).map(|column| position(table, column));
            each_row(open_table(table, extracted)?, indexes, |row| {
                banks.extend(value_bank(name, row));
            })?;
        }
    }
    Ok(facts(salt, &banks))
}

/// The columns to read: the bank of the row, then the ones that tell what it holds.
fn with_bank([kind, item, content]: [&str; 3]) -> [&str; 4] {
    [BANK_COLUMN, kind, item, content]
}

/// The bank of one row, when the row holds persona content or an attribute value.
fn value_bank(table: &str, [bank, kind, item, content]: [Option<String>; 4]) -> Option<String> {
    let row = [kind.as_deref(), item.as_deref(), content.as_deref()];
    bank.filter(|_| holds_bank_value(table, row))
}

fn facts(salt: &[u8], banks: &BTreeSet<String>) -> Vec<MemberFacts> {
    banks
        .iter()
        .map(|bank| MemberFacts::BankValues {
            marker: erased_bank_values_hash(salt, bank),
        })
        .collect()
}

#[cfg(test)]
#[path = "restore_authority_bank_values_tests.rs"]
mod restore_authority_bank_values_tests;
