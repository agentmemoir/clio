// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of `restore_authority_sqlite` that
//! prove which SQLite membership fact a payload or key-store row becomes.
//!
//! ## Owns
//! - The SQLite member-fact assertions about `classify_archive`
//!
//! ## Does not own
//! - The archive fixtures (`restore_authority_test_support`)
//! - The Postgres dump-table case (`restore_authority_dump_tests`)
//! - The authority check those facts feed (`clio-compliance` owns it)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on member facts in `restore_authority`.

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Scratch, authority, build_sqlite_archive, clean_payload, deployment_salt, empty_key_store,
    journal_denying, key_store_with_slot, sqlite_file,
};
use clio_compliance::MemberFacts;
use std::collections::BTreeSet;

#[test]
fn a_tombstone_hash_becomes_a_reference() {
    let scratch = Scratch::new("tombstone");
    let salt = deployment_salt(&scratch);
    let hash = "a".repeat(64);
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE compliance_tombstones (subject_hash TEXT NOT NULL)",
            &format!("INSERT INTO compliance_tombstones (subject_hash) VALUES ('{hash}')"),
        ],
    );
    let key = empty_key_store(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified
            .members
            .contains(&MemberFacts::Reference { subject_hash: hash }),
        "{:?}",
        classified.members
    );
    assert_eq!(classified.claim.deployment_id, "deploy-1");
    assert_eq!(classified.claim.generation, 3);
    assert_eq!(
        classified.claim.salt_fingerprint,
        Some(clio_compliance::tombstone_salt_fingerprint_of(&salt)),
        "the manifest authority's salt fingerprint reaches the claim"
    );
}

#[test]
fn an_archive_without_a_key_member_fails_closed() {
    let scratch = Scratch::new("no-key-member");
    let salt = deployment_salt(&scratch);
    let hash = "c".repeat(64);
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE compliance_tombstones (subject_hash TEXT NOT NULL)",
            &format!("INSERT INTO compliance_tombstones (subject_hash) VALUES ('{hash}')"),
        ],
    );
    // Without a key member the restore leaves the target's key store in place,
    // so the tombstone cannot be proven unreadable and is an unproven key.
    let built = build_sqlite_archive(&scratch, &payload, None, Some(authority(&salt)), None);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified
            .members
            .contains(&MemberFacts::UnprovenKey { subject_hash: hash }),
        "{:?}",
        classified.members
    );
}

#[test]
fn a_payload_subject_key_id_is_hashed_to_a_reference() {
    let scratch = Scratch::new("subject-key");
    let salt = deployment_salt(&scratch);
    let id = "subject-0007";
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE subject_keys (subject_id TEXT PRIMARY KEY, dek_ref TEXT)",
            &format!("INSERT INTO subject_keys (subject_id, dek_ref) VALUES ('{id}', 'dek')"),
        ],
    );
    let key = empty_key_store(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
    let expected = clio_store::sha256_hex(&salt, id);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::Reference {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
}

#[test]
fn a_key_store_slot_with_a_usable_key_becomes_a_live_key() {
    let scratch = Scratch::new("key-slot");
    let salt = deployment_salt(&scratch);
    let id = "subject-0042";
    let key = key_store_with_slot(&scratch, "keys.kms.db", id, "'AAAA'");
    let payload = clean_payload(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
    let expected = clio_store::sha256_hex(&salt, id);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::LiveKey {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
}

#[test]
fn a_destroyed_key_slot_is_a_content_free_reference() {
    let scratch = Scratch::new("destroyed-key-slot");
    let salt = deployment_salt(&scratch);
    let id = "subject-0043";
    let key = key_store_with_slot(&scratch, "keys.kms.db", id, "NULL");
    let payload = clean_payload(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
    let expected = clio_store::sha256_hex(&salt, id);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::Reference {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
    assert!(
        classified
            .members
            .iter()
            .all(|member| !matches!(member, MemberFacts::LiveKey { .. })),
        "a destroyed slot carries no usable key: {:?}",
        classified.members
    );
}

/// A payload subject whose archive key slot is still usable is a live key, so a
/// pre-erasure archive that carries the key refuses even from the payload.
#[test]
fn a_payload_subject_key_id_with_a_usable_slot_becomes_a_live_key() {
    let scratch = Scratch::new("payload-live-key");
    let salt = deployment_salt(&scratch);
    let id = "subject-0044";
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE subject_keys (subject_id TEXT PRIMARY KEY, dek_ref TEXT)",
            &format!("INSERT INTO subject_keys (subject_id, dek_ref) VALUES ('{id}', 'dek')"),
        ],
    );
    let key = key_store_with_slot(&scratch, "keys.kms.db", id, "'AAAA'");
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
    let expected = clio_store::sha256_hex(&salt, id);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::LiveKey {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
}

/// A subject named only in a belief, task, or failure row is still a subject
/// the archive carries: every table with a subject column is read, so an
/// archive cannot hide a denied subject by leaving it out of the item and
/// subject-key tables.
#[test]
fn every_table_with_a_subject_column_names_its_subject() {
    for table in [
        "beliefs",
        "task_records",
        "failure_records",
        "a_future_table",
    ] {
        let scratch = Scratch::new(&format!("subject-only-{table}"));
        let salt = deployment_salt(&scratch);
        let id = format!("subject-in-{table}");
        let payload = scratch.join("store.db");
        sqlite_file(
            &payload,
            &[
                &format!("CREATE TABLE \"{table}\" (id TEXT PRIMARY KEY, subject_id TEXT)"),
                &format!("INSERT INTO \"{table}\" (id, subject_id) VALUES ('row-1', '{id}')"),
            ],
        );
        let key = empty_key_store(&scratch);
        let built =
            build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
        let expected = clio_store::sha256_hex(&salt, &id);

        let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

        assert!(
            classified.members.contains(&MemberFacts::Reference {
                subject_hash: expected,
            }),
            "{table}: {:?}",
            classified.members
        );
    }
}

/// A table name in the archive is read as an identifier, never as SQL.
#[test]
fn a_hostile_table_name_is_read_as_a_name() {
    let scratch = Scratch::new("hostile-table");
    let salt = deployment_salt(&scratch);
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE \"x\"\" WHERE 0 --\" (subject_id TEXT)",
            "INSERT INTO \"x\"\" WHERE 0 --\" (subject_id) VALUES ('subject-hostile')",
        ],
    );
    let key = empty_key_store(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);
    let expected = clio_store::sha256_hex(&salt, "subject-hostile");

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    assert!(
        classified.members.contains(&MemberFacts::Reference {
            subject_hash: expected,
        }),
        "{:?}",
        classified.members
    );
}

/// SQLite matches column names without case, so a subject column declared in
/// another case still names its subject.
#[test]
fn a_subject_column_in_another_case_names_its_subject() {
    let scratch = Scratch::new("subject-column-case");
    let salt = deployment_salt(&scratch);
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE beliefs (Subject_ID TEXT)",
            "INSERT INTO beliefs (Subject_ID) VALUES ('subject-cased')",
        ],
    );
    let key = empty_key_store(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    let subject_hash = clio_store::sha256_hex(&salt, "subject-cased");
    assert!(
        classified.members.iter().any(|member| matches!(
            member,
            MemberFacts::Reference { subject_hash: found }
            | MemberFacts::UnprovenKey { subject_hash: found } if *found == subject_hash
        )),
        "{:?}",
        classified.members
    );
}

/// A link planted at a member's name is refused instead of read (#1024), so
/// another database cannot stand in for the extracted member.
#[cfg(unix)]
#[test]
fn a_member_that_is_a_link_is_refused() {
    let scratch = Scratch::new("member-link");
    let salt = deployment_salt(&scratch);
    let members = scratch.join("members");
    std::fs::create_dir(&members).expect("create the member directory");
    // Resolved as the classifier's own scratch directory is, so only the
    // member's name can be a link.
    let members = std::fs::canonicalize(&members).expect("resolve the member directory");
    let payload = members.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE beliefs (subject_id TEXT)",
            "INSERT INTO beliefs (subject_id) VALUES ('subject-linked')",
        ],
    );
    let linked = members.join("linked.db");
    std::os::unix::fs::symlink(&payload, &linked).expect("plant the link");
    let live = BTreeSet::new();

    assert!(
        super::classify_sqlite_payload(&salt, &payload, &live, true).is_ok(),
        "the member itself is read"
    );
    assert!(
        super::classify_sqlite_payload(&salt, &linked, &live, true).is_err(),
        "a link at the member's name must be refused"
    );
}

/// A member is opened read-only (#1024): a missing one is an error, not an
/// empty database created in its place that names no subject.
#[test]
fn a_missing_member_is_refused_and_not_created() {
    let scratch = Scratch::new("member-missing");
    let salt = deployment_salt(&scratch);
    let members = scratch.join("members");
    std::fs::create_dir(&members).expect("create the member directory");
    // Resolved as the classifier's own scratch directory is, so the open
    // reaches the missing name instead of stopping at a link in the
    // temporary directory's path (`/var` on macOS).
    let members = std::fs::canonicalize(&members).expect("resolve the member directory");
    let missing = members.join("missing.db");

    let read = super::classify_sqlite_payload(&salt, &missing, &BTreeSet::new(), true);

    assert!(read.is_err(), "a missing member must not read as empty");
    assert!(!missing.exists(), "the read must not create the member");
}

/// A dead-letter envelope is the only copy of a denied subject's plaintext:
/// the archive is refused even with no key slot, tombstone, or item for it,
/// while the erased marker over a blanked envelope names no subject.
#[test]
fn a_plaintext_dead_letter_of_a_denied_subject_refuses_the_archive() {
    let scratch = Scratch::new("dead-letter-plaintext");
    let salt = deployment_salt(&scratch);
    let subject = "subject-dead-letter";
    let envelope = format!(
        r#"{{"entity_kind":"task","entity_id":"t-1","content":{{"mode":"plain","data":{{"item":{{"subject_id":"{subject}"}}}}}}}}"#
    );
    let payload = |name: &str, rows: &str| {
        let path = scratch.join(name);
        sqlite_file(
            &path,
            &[
                "CREATE TABLE sync_dead_letter (sync_mutation_id TEXT PRIMARY KEY, envelope_json TEXT NOT NULL)",
                &format!("INSERT INTO sync_dead_letter VALUES {rows}"),
            ],
        );
        path
    };
    let key = empty_key_store(&scratch);
    let journal = journal_denying(&salt, &clio_store::sha256_hex(&salt, subject));
    let verdict = |payload: &std::path::Path| {
        let built =
            build_sqlite_archive(&scratch, payload, Some(&key), Some(authority(&salt)), None);
        let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");
        clio_compliance::check_archive_authority(
            &journal,
            Some(&journal),
            &classified.claim,
            &classified.members,
        )
    };

    let plaintext = payload("plain.db", &format!("('m-1', '{envelope}')"));
    let blanked = payload(
        "blanked.db",
        &format!("('m-1', '{}')", clio_store::ERASED_SYNC_PAYLOAD),
    );

    assert_eq!(
        verdict(&plaintext),
        Err(clio_compliance::AuthorityRefusal::DeniedSubject)
    );
    assert_eq!(verdict(&blanked), Ok(()));
}

#[test]
fn a_payload_that_is_not_a_sqlite_database_is_refused() {
    let scratch = Scratch::new("payload-not-sqlite");
    let salt = deployment_salt(&scratch);
    let payload = scratch.join("store.db");
    std::fs::write(&payload, vec![0x5a; 4096]).expect("write the payload");
    let key = empty_key_store(&scratch);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    assert!(classify_archive(&salt, &built.path, &built.manifest).is_err());
}

#[test]
fn a_key_store_without_a_key_column_treats_every_slot_as_live() {
    let scratch = Scratch::new("key-store-no-key-column");
    let salt = deployment_salt(&scratch);
    let subject = "subject-no-key-column";
    let payload = scratch.join("store.db");
    sqlite_file(
        &payload,
        &[
            "CREATE TABLE items (id TEXT PRIMARY KEY, subject_id TEXT)",
            &format!("INSERT INTO items VALUES ('i-1', '{subject}')"),
        ],
    );
    let key = scratch.join("keys.kms.db");
    sqlite_file(
        &key,
        &[
            "CREATE TABLE slots (subject_id TEXT PRIMARY KEY)",
            &format!("INSERT INTO slots VALUES ('{subject}')"),
        ],
    );
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    let classified = classify_archive(&salt, &built.path, &built.manifest).expect("classify");

    let live = MemberFacts::LiveKey {
        subject_hash: clio_store::sha256_hex(&salt, subject),
    };
    assert!(
        classified.members.contains(&live),
        "{:?}",
        classified.members
    );
}
