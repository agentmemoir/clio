// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of `restore_authority_dump` that
//! prove which membership fact a Postgres subject table becomes, and that a
//! content table becomes none.
//!
//! ## Owns
//! - The Postgres dump-table assertions about `classify_archive`
//!
//! ## Does not own
//! - The archive fixtures (`restore_authority_test_support`)
//! - The SQLite member-fact cases (`restore_authority_sqlite_tests`)
//! - The authority check those facts feed (`clio-compliance` owns it)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on Postgres dump tables in `restore_authority`.

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Scratch, build_postgres_archive, deployment_salt, empty_key_store, journal_denying,
};
use clio_compliance::MemberFacts;

#[test]
fn a_postgres_subject_table_becomes_a_reference_and_content_does_not() {
    let scratch = Scratch::new("postgres");
    let salt = deployment_salt(&scratch);
    let hash = "b".repeat(64);
    let tombstone_copy = format!("{hash}\tCOMPLIANCE_CRYPTO_SHRED\n");
    let subject_id = "subject-0009";
    let subject_copy = format!("{subject_id}\tdek\tactive\n");
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[
            (
                "compliance_tombstones",
                &["subject_hash", "reason_code"],
                tombstone_copy.as_bytes(),
            ),
            ("items", &["id", "subject_id"], b"item-1\tsubject-0009\n"),
            (
                "subject_keys",
                &["subject_id", "dek_ref", "status"],
                subject_copy.as_bytes(),
            ),
            ("triples", &["id"], b"triple-1\n"),
        ],
        Some(&key),
        &salt,
    );
    let expected = clio_store::sha256_hex(&salt, subject_id);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified
            .members
            .contains(&MemberFacts::Reference { subject_hash: hash }),
        "{:?}",
        classified.members
    );
    assert!(
        classified.members.contains(&MemberFacts::Reference {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
    // The subject key and the item row name the same subject, so one hash
    // covers both, and the content table names no subject.
    assert!(
        classified
            .members
            .iter()
            .filter(|member| matches!(member, MemberFacts::None))
            .count()
            >= 3,
        "{:?}",
        classified.members
    );
}

/// Beliefs, task records, and failure records keep their subject link, so a
/// dump table that declares a subject column names its subject even when the
/// item and subject-key tables do not.
#[test]
fn a_postgres_table_with_a_subject_column_names_its_subject() {
    let scratch = Scratch::new("postgres-subject-tables");
    let salt = deployment_salt(&scratch);
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[
            (
                "beliefs",
                &["id", "subject_id"],
                b"belief-1\tsubject-belief\n",
            ),
            (
                "failure_records",
                &["id", "subject_id"],
                b"failure-1\tsubject-failure\n",
            ),
            (
                "task_records",
                &["id", "subject_id"],
                b"task-1\tsubject-task\n",
            ),
        ],
        Some(&key),
        &salt,
    );

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    for subject in ["subject-belief", "subject-task", "subject-failure"] {
        assert!(
            classified.members.contains(&MemberFacts::Reference {
                subject_hash: clio_store::sha256_hex(&salt, subject),
            }),
            "{subject}: {:?}",
            classified.members
        );
    }
}

/// A dump's column names are matched without case, as SQL resolves them.
#[test]
fn a_postgres_subject_column_in_another_case_names_its_subject() {
    let scratch = Scratch::new("postgres-column-case");
    let salt = deployment_salt(&scratch);
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[(
            "beliefs",
            &["id", "Subject_ID"],
            b"belief-1\tsubject-cased\n",
        )],
        Some(&key),
        &salt,
    );

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::Reference {
            subject_hash: clio_store::sha256_hex(&salt, "subject-cased"),
        }),
        "{:?}",
        classified.members
    );
}

/// The staged dump meta is read through an open that refuses a link at its
/// name.
#[cfg(unix)]
#[test]
fn a_dump_meta_reached_through_a_link_is_refused() {
    let scratch = Scratch::new("postgres-meta-link");
    let salt = deployment_salt(&scratch);
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[("triples", &["id"], b"triple-1\n")],
        Some(&key),
        &salt,
    );
    let dir = scratch.join("extracted");
    std::fs::create_dir_all(&dir).expect("create the extraction directory");
    let extracted =
        clio_backup::extract_members(&built.path, &built.manifest, &dir).expect("extract");
    super::read_dump_meta(&extracted.payload.file).expect("the staged meta reads");
    let link = scratch.join("linked-meta");
    std::os::unix::fs::symlink(extracted.payload.file.path(), &link).expect("plant the link");
    let linked = clio_backup::StagedFile::adopt(link, 0, String::new());

    assert!(
        super::read_dump_meta(&linked).is_err(),
        "a link at the dump meta's name is refused"
    );
}

#[test]
fn a_postgres_plaintext_dead_letter_of_a_denied_subject_refuses_the_archive() {
    // A subject id outside ASCII hashes as the same UTF-8 text the store holds.
    for subject in ["subject-dead-letter", "s\u{fc}bject-dead-letter"] {
        refuses_a_postgres_dead_letter_of(subject);
    }
}

fn refuses_a_postgres_dead_letter_of(subject: &str) {
    let scratch = Scratch::new("postgres-dead-letter");
    let salt = deployment_salt(&scratch);
    let row = format!(
        "m-1\t{{\"entity_kind\":\"item\",\"content\":{{\"mode\":\"plain\",\"data\":{{\"subject_id\":\"{subject}\"}}}}}}\nm-2\t{}\n",
        clio_store::ERASED_SYNC_PAYLOAD
    );
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[(
            "sync_dead_letter",
            &["sync_mutation_id", "envelope_json"],
            row.as_bytes(),
        )],
        Some(&key),
        &salt,
    );

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    let journal = journal_denying(&salt, &clio_store::sha256_hex(&salt, subject));
    assert_eq!(
        clio_compliance::check_archive_authority(
            &journal,
            Some(&journal),
            &classified.claim,
            &classified.members,
        ),
        Err(clio_compliance::AuthorityRefusal::DeniedSubject),
        "{:?}",
        classified.members
    );
}

#[test]
fn a_postgres_dead_letter_table_without_its_envelope_column_is_refused() {
    let scratch = Scratch::new("postgres-dead-letter-no-envelope");
    let salt = deployment_salt(&scratch);
    let key = empty_key_store(&scratch);
    let built = build_postgres_archive(
        &scratch,
        &[("sync_dead_letter", &["sync_mutation_id"], b"m-1\n")],
        Some(&key),
        &salt,
    );

    assert!(classify_archive(&salt, &built.path, &built.manifest).is_err());
}

/// The owner column names the subject of a sealed sync copy in either table. A
/// dump of an earlier release has no such column and still classifies.
#[test]
fn a_postgres_sync_copy_owned_by_a_denied_subject_refuses_the_archive() {
    let owner = r#"{"subjects":["subject-owner"],"items":[]}"#;
    let current = format!("m-1\tsealed\t{owner}\nm-2\tsealed\t\\N\n");
    let earlier = "m-1\tsealed\n".to_owned();
    let refused = Err(clio_compliance::AuthorityRefusal::DeniedSubject);
    for (table, content) in [
        ("sync_mutations", "content_sealed"),
        ("sync_dead_letter", "envelope_json"),
    ] {
        let with_owner = ["sync_mutation_id", content, "copy_owner"];
        for (columns, rows, expected) in [
            (&with_owner[..], &current, refused),
            (&with_owner[..2], &earlier, Ok(())),
        ] {
            let scratch = Scratch::new("postgres-copy-owner");
            let salt = deployment_salt(&scratch);
            let key = empty_key_store(&scratch);
            let built = build_postgres_archive(
                &scratch,
                &[(table, columns, rows.as_bytes())],
                Some(&key),
                &salt,
            );
            let classified =
                classify_archive(&salt, &built.path, &built.manifest).expect("classify");
            let journal = journal_denying(&salt, &clio_store::sha256_hex(&salt, "subject-owner"));
            assert_eq!(
                clio_compliance::check_archive_authority(
                    &journal,
                    Some(&journal),
                    &classified.claim,
                    &classified.members,
                ),
                expected,
                "{table} {columns:?}"
            );
        }
    }
}
