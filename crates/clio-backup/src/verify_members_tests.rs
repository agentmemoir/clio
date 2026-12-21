// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module unit-tests the per-member checks: the key check's size
//! comparison on a staged key member, and the injected integrity check's
//! verdict naming whose check ran.
//!
//! ## Owns
//! - Unit coverage for `verify_members`
//!
//! ## Does not own
//! - The whole verify pass (see `verify_tests`, `verify_key_integrity_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::fixtures::{Scratch, key_source, request, staged_payload};
use clio_types::ErrorCode;

/// Create an archive that carries a key member and return its path.
fn archive_with_keys(scratch: &Scratch) -> std::path::PathBuf {
    let mut req = request(scratch.path(), staged_payload(scratch.path(), 20));
    req.keys = Some(key_source(scratch.path(), 2));
    crate::create::create_archive(&req).expect("create").path
}

#[test]
fn the_integrity_verdict_names_whose_check_ran() {
    let scratch = Scratch::new("verify-members-integrity");
    let staged = staging::stage_bytes(b"member", scratch.path(), "member").expect("stage");

    let keys = integrity_check(KEY_MEMBER, &staged, &mut |_| Ok(()));
    assert!(keys.ok);
    assert_eq!(keys.member, format!("{KEY_MEMBER} integrity"));
    assert_eq!(keys.detail, "the key store's own integrity check passed");

    let store = integrity_check("store.db", &staged, &mut |_| {
        Err(AmError::new(ErrorCode::ArchiveCorrupt, "stub"))
    });
    assert!(!store.ok);
    assert_eq!(store.member, "store.db integrity");
    assert!(
        store
            .detail
            .starts_with("the store's own integrity check failed: "),
        "{}",
        store.detail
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
    let staged =
        stage_payload(&mut reader, scratch.path(), KEY_MEMBER, "verify-keys").expect("stage");
    let check = key_check(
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
