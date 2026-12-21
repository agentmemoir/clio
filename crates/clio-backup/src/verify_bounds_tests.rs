// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a verify pass inflates no more than the archive's
//! manifest declares, plus small fixed slack.
//!
//! ## Owns
//! - The declared-size bound on `verify_archive`
//!
//! ## Does not own
//! - The reader's own cap enforcement (`container_reader`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the declared-size bound of `verify`.

use super::verify_archive;
use crate::container::ArchiveReader;
use crate::create::create_archive;
use crate::fixtures::{Scratch, pad, request, staged_payload};
use crate::tar_header::{HEADER_SIZE, build_header};
use clio_types::{AmError, ErrorCode};
use flate2::write::GzEncoder;
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[allow(clippy::unnecessary_wraps)]
fn always_ok(_path: &Path) -> Result<(), AmError> {
    Ok(())
}

/// A real archive with one undeclared member of `extra` zero bytes appended
/// after its declared members. Zeros compress about a thousand to one, so the
/// file stays small whatever it decodes to.
fn archive_with_undeclared(scratch: &Scratch, extra: usize) -> PathBuf {
    let payload = staged_payload(scratch.path(), 7);
    let report = create_archive(&request(scratch.path(), payload)).expect("create the archive");
    let file = std::fs::File::open(&report.path).expect("open the archive");
    let mut reader = ArchiveReader::new(file).expect("open the reader");
    let mut raw: Vec<u8> = Vec::new();
    while let Some(header) = reader.next_member().expect("next member") {
        let mut body = Vec::new();
        reader.read_current(&mut body).expect("read a member body");
        raw.extend(build_header(&header.name, body.len() as u64).expect("header"));
        raw.extend_from_slice(&body);
        raw.extend(pad(&body));
    }
    let zeros = vec![0u8; extra];
    raw.extend(build_header("dump/extra.bin", zeros.len() as u64).expect("header"));
    raw.extend_from_slice(&zeros);
    raw.extend(pad(&zeros));
    raw.extend_from_slice(&[0u8; 2 * HEADER_SIZE]);
    let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).expect("gzip write");
    std::fs::write(&report.path, encoder.finish().expect("gzip finish")).expect("write");
    report.path
}

/// The refusal names the total cap and the member that crossed it.
fn assert_total_cap(error: &AmError) {
    assert_eq!(error.code, ErrorCode::ArchiveCorrupt, "{}", error.message);
    assert!(
        error.message.contains("total inflated-size cap"),
        "the refusal names the cap: {}",
        error.message
    );
    assert!(
        error.message.contains("dump/extra.bin"),
        "the refusal names the member: {}",
        error.message
    );
}

/// An undeclared member far larger than the slack is refused mid-stream,
/// instead of being decoded in full and listed as untrusted.
#[test]
fn an_undeclared_member_past_the_declared_total_is_refused() {
    let scratch = Scratch::new("verify-declared-cap");
    let archive = archive_with_undeclared(&scratch, 4 * 1024 * 1024);
    let Err(error) = verify_archive(&archive, &mut always_ok, &mut |_| Ok(())) else {
        panic!("the archive is refused");
    };
    assert_total_cap(&error);
}

/// A small undeclared member still fits the slack and is listed, so the
/// bound refuses inflation, not the report.
#[test]
fn a_small_undeclared_member_is_still_listed() {
    let scratch = Scratch::new("verify-declared-slack");
    let archive = archive_with_undeclared(&scratch, 1024);
    let report = verify_archive(&archive, &mut always_ok, &mut |_| Ok(())).expect("verify");
    assert_eq!(report.unlisted, vec!["dump/extra.bin".to_owned()]);
}
