// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the COPY text reader: the
//! column a row yields, the end marker, the null marker, rows without the
//! column, the escapes one value carries, and the refusal a read error makes.
//!
//! ## Owns
//! - Every assertion about `copy_rows` and `copy_unescape`
//! - The failing reader the read-error case drives
//!
//! ## Does not own
//! - The reader those tests exercise (`restore_authority_copy` owns it)
//! - Where the dump table bytes come from (`restore_authority` owns that)
//!
//! ## Boundary
//!
//! Changes to how COPY text is parsed should normally require changes here.
//! Changes to how an archive is classified should not.
//!
//! Keep this module focused on the COPY text reader's tests.

use super::super::ClassifyRefusal;
use super::{copy_rows, copy_unescape};
use clio_types::ErrorCode;
use std::io::BufRead;

struct FailingReader;

impl std::io::Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("closed"))
    }
}

impl BufRead for FailingReader {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        Err(std::io::Error::other("closed"))
    }

    fn consume(&mut self, _amt: usize) {}
}

fn unescape(value: &[u8]) -> String {
    copy_unescape(value).expect("the value is UTF-8")
}

fn column(input: &[u8], index: usize) -> Vec<String> {
    copy_rows(input, [Some(index)])
        .expect("the read succeeds")
        .into_iter()
        .flatten()
        .flatten()
        .collect()
}

#[test]
fn copy_rows_reads_the_chosen_column_of_every_row() {
    assert_eq!(column(b"a\tb\nc\td\n", 0), ["a", "c"]);
    assert_eq!(column(b"a\tb\nc\td\n", 1), ["b", "d"]);
}

#[test]
fn copy_rows_reads_a_last_row_without_a_newline() {
    assert_eq!(column(b"a\tb", 1), ["b"]);
}

#[test]
fn copy_rows_stops_at_the_end_marker() {
    assert_eq!(column(b"a\n\\.\nb\n", 0), ["a"]);
}

#[test]
fn copy_rows_skips_a_null_value() {
    assert_eq!(column(b"a\t\\N\n", 1), [] as [std::string::String; 0]);
}

#[test]
fn copy_rows_skips_a_row_without_the_column() {
    assert_eq!(column(b"a\nb\tc\n", 1), ["c"]);
}

#[test]
fn copy_rows_reports_a_read_failure() {
    let result = copy_rows(FailingReader, [Some(0)]).expect_err("the read fails");
    assert!(matches!(result, ClassifyRefusal::Io(_)), "got {result:?}");
    assert_eq!(result.code(), ErrorCode::Internal);
}

/// The values of one row stay together, and a missing one keeps its place.
#[test]
fn copy_rows_reads_several_columns_of_one_row() {
    let rows = copy_rows(&b"a\tb\tc\n\\N\te\tf\n"[..], [Some(2), None, Some(0)])
        .expect("the read succeeds");
    let text = |value: &str| Some(value.to_owned());
    assert_eq!(
        rows.into_iter().collect::<Vec<_>>(),
        [[text("c"), None, text("a")], [text("f"), None, None]]
    );
}

#[test]
fn copy_unescape_restores_the_control_escapes() {
    assert_eq!(
        unescape(b"\\t\\n\\r\\b\\f\\v"),
        "\t\n\r\u{0008}\u{000c}\u{000b}"
    );
}

#[test]
fn copy_unescape_keeps_an_escaped_backslash() {
    assert_eq!(unescape(b"a\\\\b"), "a\\b");
}

#[test]
fn copy_unescape_drops_an_unknown_escape() {
    assert_eq!(unescape(b"\\x"), "x");
}

#[test]
fn copy_unescape_keeps_a_trailing_backslash() {
    assert_eq!(unescape(b"a\\"), "a\\");
}

#[test]
fn copy_unescape_keeps_a_multibyte_character() {
    assert_eq!(
        unescape("s\u{fc}bject-\u{e9}".as_bytes()),
        "s\u{fc}bject-\u{e9}"
    );
}

#[test]
fn copy_rows_refuses_a_value_that_is_not_utf8() {
    let result = copy_rows(&b"a\t\xff\n"[..], [Some(1)]).expect_err("not UTF-8");
    assert!(matches!(result, ClassifyRefusal::Io(_)), "got {result:?}");
    assert_eq!(result.code(), ErrorCode::ArchiveCorrupt);
}
