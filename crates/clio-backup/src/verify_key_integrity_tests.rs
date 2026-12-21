// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the verify pass's key member: it is staged beside the
//! archive, handed byte for byte to the injected key-store check, failed under
//! its own `keys.kms.db integrity` name when that check refuses it, and never
//! left on disk; and its size is compared with the manifest's record.
//!
//! ## Owns
//! - The key-member staging and key-store check assertions of `verify`
//!
//! ## Does not own
//! - The key store's real integrity check (see `clio-store`)
//! - The payload checks (see `verify_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::fixtures::{Scratch, key_source, key_store_file, request, staged_payload};

/// Create an archive that carries a key member and return its path.
fn archive_with_keys(scratch: &Scratch) -> PathBuf {
    let mut req = request(scratch.path(), staged_payload(scratch.path(), 20));
    req.keys = Some(key_source(scratch.path(), 2));
    crate::create::create_archive(&req).expect("create").path
}

fn key_integrity_name() -> String {
    format!("{KEY_MEMBER} integrity")
}

/// A key store with the right head and size can still hold damaged pages. The
/// key-store check sees the member's exact bytes, and its refusal fails the
/// pass under its own name with its own detail.
#[test]
fn a_key_member_the_key_store_check_refuses_fails_the_pass() {
    let scratch = Scratch::new("verify-key-integrity-refused");
    let path = archive_with_keys(&scratch);
    let mut seen = Vec::new();
    let report = verify_archive(&path, &mut |_| Ok(()), &mut |staged: &Path| {
        seen.push(std::fs::read(staged).expect("read the staged key member"));
        Err(AmError::new(
            ErrorCode::InvalidArgument,
            "stub: damaged pages",
        ))
    })
    .expect("verify");

    let name = key_integrity_name();
    assert!(!report.ok, "{report:?}");
    assert_eq!(report.failed(), vec![name.as_str()], "{report:?}");
    let check = report
        .members
        .iter()
        .find(|check| check.member == name)
        .expect("the key-store check is reported");
    assert!(
        check.detail.contains(
            "the key store's own integrity check failed: invalid_argument: stub: damaged pages"
        ),
        "{}",
        check.detail
    );
    let original = std::fs::read(key_store_file(scratch.path())).expect("the key store");
    assert_eq!(
        seen,
        vec![original],
        "the check sees the member's exact bytes"
    );
}

#[test]
fn a_key_member_the_key_store_check_accepts_passes() {
    let scratch = Scratch::new("verify-key-integrity-ok");
    let path = archive_with_keys(&scratch);
    let report = verify_archive(&path, &mut |_| Ok(()), &mut |_| Ok(())).expect("verify");

    assert!(report.ok, "{report:?}");
    assert!(
        report
            .members
            .iter()
            .any(|check| check.member == key_integrity_name()
                && check.detail == "the key store's own integrity check passed"),
        "{report:?}"
    );
}

#[test]
fn an_archive_without_keys_never_calls_the_key_store_check() {
    let scratch = Scratch::new("verify-key-integrity-none");
    let req = request(scratch.path(), staged_payload(scratch.path(), 20));
    let path = crate::create::create_archive(&req).expect("create").path;
    let mut calls = 0;
    let report = verify_archive(&path, &mut |_| Ok(()), &mut |_| {
        calls += 1;
        Ok(())
    })
    .expect("verify");

    assert!(report.ok, "{report:?}");
    assert_eq!(calls, 0);
}

#[test]
fn the_staged_key_member_never_survives_the_verification() {
    let scratch = Scratch::new("verify-key-cleanup");
    let path = archive_with_keys(&scratch);
    let refused = verify_archive(&path, &mut |_| Ok(()), &mut |_| {
        Err(AmError::new(ErrorCode::InvalidArgument, "stub"))
    })
    .expect("verify");
    assert!(!refused.ok);

    let staged: Vec<String> = std::fs::read_dir(scratch.path())
        .expect("read")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("verify-keys"))
        .collect();
    assert!(
        staged.is_empty(),
        "staged key files left behind: {staged:?}"
    );
}

#[test]
fn a_key_member_whose_size_disagrees_with_the_manifest_fails() {
    let scratch = Scratch::new("verify-keys-size");
    let path = archive_with_keys(&scratch);
    let manifest = crate::inventory::read_manifest(&path).expect("manifest");
    let recorded = manifest.keys.bytes.expect("the manifest records");
    let mut reader = ArchiveReader::new(std::fs::File::open(&path).expect("open")).expect("reader");
    loop {
        let next = reader.next_member().expect("next");
        if next.expect("a key member exists").name == KEY_MEMBER {
            break;
        }
        reader.skip_current().expect("skip");
    }
    let staged = crate::verify_members::stage_payload(
        &mut reader,
        scratch.path(),
        KEY_MEMBER,
        "verify-keys",
    )
    .expect("stage");
    let check = crate::verify_members::key_check(
        &staged,
        manifest.keys.carries_key_member(),
        Some(recorded + 1),
    )
    .expect("key check");
    assert!(!check.ok, "{}", check.detail);
    let d = &check.detail;
    assert!(d.contains("the manifest records"), "{}", d);
    assert!(d.contains("the member holds"), "{}", d);
}
