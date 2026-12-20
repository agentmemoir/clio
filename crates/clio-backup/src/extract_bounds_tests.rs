// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that an extraction inflates no more than the archive's
//! manifest declares, plus small fixed slack.
//!
//! ## Owns
//! - The declared-size bound and free-space pre-flight on `extract_members`
//!
//! ## Does not own
//! - The reader's own cap enforcement (`container_reader`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the declared-size bound of `extract`.

use super::extract_members;
use crate::container::ArchiveReader;
use crate::create::{KeySource, create_archive};
use crate::fixtures::{Scratch, dir_entries, pad, request, staged_payload};
use crate::inventory::read_manifest;
use crate::postgres_archive_fixtures::{dump_meta, postgres_request};
use crate::staging::stage_bytes;
use crate::tar_header::{HEADER_SIZE, build_header};
use clio_types::{AmError, ErrorCode};
use flate2::write::GzEncoder;
use std::io::Write as _;
use std::path::PathBuf;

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
/// instead of being decoded in full and skipped, and nothing staged stays.
#[test]
fn an_undeclared_member_past_the_declared_total_is_refused() {
    let scratch = Scratch::new("extract-declared-cap");
    let archive = archive_with_undeclared(&scratch, 4 * 1024 * 1024);
    let dir = scratch.join("restored");
    crate::staging::ensure_backup_dir(&dir).expect("create the staging directory");
    let manifest = read_manifest(&archive).expect("manifest");
    let Err(error) = extract_members(&archive, &manifest, &dir) else {
        panic!("the archive is refused");
    };
    assert_total_cap(&error);
    assert!(
        dir_entries(&dir).is_empty(),
        "staged files were left: {:?}",
        dir_entries(&dir)
    );
}

/// A manifest that declares more than the staging filesystem can hold is
/// refused before a member is staged.
#[test]
fn a_declared_total_the_filesystem_cannot_hold_is_refused_first() {
    let scratch = Scratch::new("extract-declared-room");
    let archive = archive_with_undeclared(&scratch, 0);
    let dir = scratch.join("restored");
    crate::staging::ensure_backup_dir(&dir).expect("create the staging directory");
    let mut manifest = read_manifest(&archive).expect("manifest");
    manifest.payload.bytes = u64::MAX / 2;
    let Err(error) = extract_members(&archive, &manifest, &dir) else {
        panic!("the archive is refused");
    };
    assert_eq!(error.code, ErrorCode::QuotaExceeded, "{}", error.message);
    assert!(
        dir_entries(&dir).is_empty(),
        "staged files were left: {:?}",
        dir_entries(&dir)
    );
}

/// The key member follows the table members, so the check made before the
/// tables are staged also asks for the key member's room.
#[test]
fn the_table_room_check_reserves_the_key_member_still_to_come() {
    let scratch = Scratch::new("extract-owed-key");
    let (meta, members) = dump_meta(&scratch, &[("items", b"row-1\n")]);
    let mut request = postgres_request(&scratch, &meta, members);
    let key = b"SQLite format 3\0 key store";
    request.keys = Some(KeySource {
        file: stage_bytes(key, scratch.path(), "keys").expect("stage the key"),
        subjects: 1,
    });
    let report = crate::create_archive(&request).expect("assemble the archive");
    let manifest = read_manifest(&report.path).expect("manifest");
    let dir = scratch.join("restored");
    crate::staging::ensure_backup_dir(&dir).expect("create the staging directory");
    let asked = std::cell::RefCell::new(Vec::new());

    super::extract_members_with(&report.path, &manifest, &dir, &|_, bytes| {
        asked.borrow_mut().push(bytes);
        Ok(())
    })
    .expect("extract");

    assert_eq!(
        *asked.borrow(),
        [
            manifest.declared_member_bytes(),
            meta.table_member_bytes() + key.len() as u64
        ]
    );
}

/// A key member size the container could never hold is refused like the
/// payload's, so it cannot raise a reader's inflation cap.
#[test]
fn a_keys_bytes_over_the_member_cap_is_refused() {
    let scratch = Scratch::new("extract-keys-cap");
    let archive = archive_with_undeclared(&scratch, 0);
    let mut manifest = read_manifest(&archive).expect("manifest");
    manifest.keys.included = true;
    manifest.keys.member = Some(crate::KEY_MEMBER.to_owned());
    manifest.keys.bytes = Some(crate::container::MAX_PAYLOAD_BYTES + 1);
    let err = manifest.validate().expect_err("refused");
    assert!(err.message.contains("keys.bytes"), "{}", err.message);
}
