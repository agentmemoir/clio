// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading plaintext column values out of a
//! Postgres COPY text dump table.
//!
//! ## Owns
//! - `copy_rows`, which yields the values of the chosen columns of every row
//! - `copy_unescape`, which undoes the COPY text escapes
//!
//! ## Does not own
//! - Where the dump table bytes come from (`restore_authority` owns that)
//! - The authority check itself (`clio-compliance` owns that)
//!
//! ## Boundary
//!
//! Changes to how COPY text is parsed should normally require changes here.
//! Changes to how an archive is classified should not.
//!
//! Keep this module focused on the COPY text reader.

#[cfg(test)]
#[path = "restore_authority_copy_tests.rs"]
mod restore_authority_copy_tests;

use super::ClassifyRefusal;
use super::restore_authority_slots::Rows;
use clio_types::{AmError, ErrorCode};
use std::io::BufRead;

/// The distinct values of the columns at `indexes` in the `COPY` text rows that
/// `reader` yields.
///
/// `COPY` text separates columns with a tab and rows with a newline, and
/// escapes a control character or a backslash with a leading backslash. `\N`
/// is SQL NULL and reads as `None`, as does a column with no index or a row
/// that ends before it, and the `\.` end marker stops the read. A value that is
/// not UTF-8 is refused: it cannot be the subject id it would be hashed as.
pub(super) fn copy_rows<R: BufRead, const N: usize>(
    reader: R,
    indexes: [Option<usize>; N],
) -> Result<Rows<N>, ClassifyRefusal> {
    let mut rows = Rows::new();
    each_row(reader, indexes, |row| {
        rows.insert(row);
    })?;
    Ok(rows)
}

/// Hand each row [`copy_rows`] would return to `each`, one at a time, for a
/// caller that needs a column too large to keep.
pub(super) fn each_row<R: BufRead, const N: usize>(
    mut reader: R,
    indexes: [Option<usize>; N],
    mut each: impl FnMut([Option<String>; N]),
) -> Result<(), ClassifyRefusal> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).map_err(|error| {
            ClassifyRefusal::Io(AmError::new(
                ErrorCode::Internal,
                format!("reading a dump table member: {error}"),
            ))
        })?;
        if read == 0 {
            break;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line == b"\\." {
            break;
        }
        let mut row = [const { None }; N];
        for (at, value) in line.split(|&byte| byte == b'\t').enumerate() {
            for (cell, index) in row.iter_mut().zip(indexes) {
                if index == Some(at) && value != b"\\N" {
                    *cell = Some(copy_unescape(value)?);
                }
            }
        }
        each(row);
    }
    Ok(())
}

/// Undo the `COPY` text escapes in one value, which is UTF-8 text.
fn copy_unescape(value: &[u8]) -> Result<String, ClassifyRefusal> {
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        out.push(match bytes.next() {
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'r') => b'\r',
            Some(b'b') => 0x08,
            Some(b'f') => 0x0c,
            Some(b'v') => 0x0b,
            Some(escaped) => escaped,
            None => b'\\',
        });
    }
    String::from_utf8(out).map_err(|error| {
        ClassifyRefusal::Io(AmError::new(
            ErrorCode::ArchiveCorrupt,
            format!("a dump table value is not UTF-8: {error}"),
        ))
    })
}
