// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of which slot names a SQLite
//! `subject_bank_keys` row may carry.
//!
//! ## Owns
//! - The member-fact assertions about the slot a row names
//!
//! ## Does not own
//! - The archive fixtures (`restore_authority_test_support`)
//! - The other SQLite member facts (`restore_authority_sqlite_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the slot name of a row.

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Scratch, authority, build_sqlite_archive, deployment_salt, sqlite_file,
};
use clio_compliance::MemberFacts;

/// A `subject_bank_keys` row of an archive with a key member that names a slot
/// neither the subject's shared slot nor the name the archive's tag makes for
/// the pair is an unknown member: no write of the archive's own format records
/// such a row. An archive without a key member carries no tag and no usable
/// key the row could divert, so its rows are read as before.
#[test]
fn a_row_that_names_no_slot_of_its_pair_is_an_unknown_member() {
    for (keyed, unknown) in [(true, 1), (false, 0)] {
        let scratch = Scratch::new("row-untrusted");
        let salt = deployment_salt(&scratch);
        let payload = scratch.join("store.db");
        sqlite_file(
            &payload,
            &[
                "CREATE TABLE subject_bank_keys (bank_id TEXT, subject_id TEXT, slot TEXT)",
                "INSERT INTO subject_bank_keys VALUES ('a', 's', 'junk')",
            ],
        );
        let key = if keyed {
            let key = scratch.join("keys.kms.db");
            sqlite_file(
                &key,
                &[
                    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)",
                    "INSERT INTO meta VALUES ('bank_slot_tag', 'tag-1')",
                    "CREATE TABLE slots (subject_id TEXT PRIMARY KEY, version INTEGER, key_b64 TEXT)",
                ],
            );
            Some(key)
        } else {
            None
        };
        let built = build_sqlite_archive(
            &scratch,
            &payload,
            key.as_deref(),
            Some(authority(&salt)),
            None,
        );

        let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

        assert_eq!(
            classified
                .members
                .iter()
                .filter(|member| matches!(member, MemberFacts::Unknown))
                .count(),
            unknown,
            "{:?}",
            classified.members
        );
    }
}

/// A row may name the subject's shared slot, or the pair name the key store's
/// own tag makes, and the archive then classifies as before.
#[test]
fn a_row_may_name_the_shared_slot_or_the_paired_name() {
    let scratch = Scratch::new("row-trusted");
    let salt = deployment_salt(&scratch);
    let slot = clio_types::subject_bank_key_slot("tag-1", "a", "s");
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE subject_bank_keys (bank_id TEXT, subject_id TEXT, slot TEXT)",
            &format!("INSERT INTO subject_bank_keys VALUES ('a', 's', '{slot}')"),
            "INSERT INTO subject_bank_keys VALUES ('b', 't', 't')",
        ],
    );
    let key = scratch.join("keys.kms.db");
    sqlite_file(
        &key,
        &[
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)",
            "INSERT INTO meta VALUES ('bank_slot_tag', 'tag-1')",
            "CREATE TABLE slots (subject_id TEXT PRIMARY KEY, version INTEGER, key_b64 TEXT)",
            &format!("INSERT INTO slots VALUES ('{slot}', 1, 'AAAA')"),
            "INSERT INTO slots VALUES ('t', 1, 'AAAA')",
        ],
    );
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        !classified
            .members
            .iter()
            .any(|member| matches!(member, MemberFacts::Unknown)),
        "both rows name a slot of their pair: {:?}",
        classified.members
    );
    assert!(
        classified.members.contains(&MemberFacts::LiveKey {
            subject_hash: clio_store::sha256_hex(&salt, "s"),
            bank: Some("a".to_owned()),
        }),
        "the live pair slot is the key of its pair: {:?}",
        classified.members
    );
}
