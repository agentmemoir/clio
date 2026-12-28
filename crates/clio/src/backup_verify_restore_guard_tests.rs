// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests what `clio backup verify` says about a restore of the
//! archive on this deployment.
//!
//! ## Owns
//! - The pass, refused, and not-checked answers in both views
//! - The proof that verify creates no journal and no salt
//!
//! ## Does not own
//! - An unknown key slot and the denial of a bank, on both backends (see the
//!   `old_archive_restore` scenarios)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use crate::backup_cli_fixtures::{
    Scratch, archive_with_wrong_digest, ensure_journal, populated_store, run_in, run_json_in,
    seed_copy_custody, snapshot,
};
use crate::backup_cli_fixtures_handmade::hand_built_archive;
use crate::restore_authority::ClassifyRefusal;
use crate::restore_authority::restore_authority_test_support as archives;
use clio_types::AmError;
use std::path::PathBuf;
use std::process::ExitCode;

/// The journal of the deployment `scratch` holds.
fn journal(scratch: &Scratch) -> PathBuf {
    scratch.join(clio_config::ERASURE_JOURNAL_FILE_NAME)
}

/// The salt file of that journal.
fn salt(scratch: &Scratch) -> PathBuf {
    journal(scratch).with_extension("json.salt")
}

/// Verify `id` and return the exit code and the JSON report.
fn verify(scratch: &Scratch, id: &str) -> (ExitCode, Value) {
    let (code, report, _) = run_json_in(scratch, &["verify", id]);
    (code, report)
}

#[test]
fn an_archive_the_guard_accepts_passes_and_states_the_time_of_the_denials() {
    let scratch = Scratch::new("guard-pass");
    let id = snapshot(&scratch, 2);

    let (code, report) = verify(&scratch, &id);
    assert_eq!(code, ExitCode::SUCCESS, "{report}");
    assert_eq!(report["restore_guard"]["result"], "pass", "{report}");
    assert_eq!(report["restore_guard"]["denials"], DENIALS, "{report}");
    let (_, text, _) = run_in(&scratch, &["verify", &id], true);
    assert!(text.contains("pass restore guard"), "{text}");
    assert!(text.contains(DENIALS), "{text}");
}

#[test]
fn a_live_key_of_a_subject_denied_after_the_backup_fails_the_verify() {
    let scratch = Scratch::new("guard-denied");
    let id = snapshot(&scratch, 1);
    let key = clio_compliance::tombstone_salt_at(&journal(&scratch)).expect("the salt");
    let hash = clio_store::sha256_hex(&key, "subject-other");
    clio_compliance::record_denial(&journal(&scratch), &hash, None, &["demo".to_owned()])
        .expect("deny another subject");
    assert_eq!(verify(&scratch, &id).0, ExitCode::SUCCESS);

    let hash = clio_store::sha256_hex(&key, "subject-item-0000");
    clio_compliance::record_denial(&journal(&scratch), &hash, None, &["demo".to_owned()])
        .expect("deny the archived subject");

    let (code, report) = verify(&scratch, &id);
    assert_eq!(code, ExitCode::from(1), "{report}");
    assert_eq!(report["ok"], false, "{report}");
    assert_eq!(report["failed"], json!(["restore guard"]), "{report}");
    let (code, text, _) = run_in(&scratch, &["verify", &id], true);
    assert_eq!(code, ExitCode::from(1), "{text}");
    assert!(text.contains(") FAILED\n"), "{text}");
    let reason = AuthorityRefusal::DeniedSubject.to_string();
    let line = format!("FAIL restore guard · {reason} · {DENIALS}");
    assert!(text.contains(&line), "{text}");
}

/// Verify fails `id` on the restore guard alone, for content it cannot read.
fn assert_refused_as_unreadable(scratch: &Scratch, id: &str, case: &str) {
    let (code, report) = verify(scratch, id);
    assert_eq!(code, ExitCode::from(1), "{case}: {report}");
    assert_eq!(report["ok"], false, "{case}: {report}");
    assert_eq!(
        report["failed"],
        json!(["restore guard"]),
        "{case}: {report}"
    );
    let guard = &report["restore_guard"];
    assert_eq!(guard["result"], "refused", "{case}: {report}");
}

#[test]
fn a_sqlite_value_that_is_not_text_is_refused_by_verify_and_restore() {
    for (case, value) in [
        ("blob", "x'00ff'"),
        ("not-utf8", "CAST(x'ff' AS TEXT)"),
        ("number", "7"),
    ] {
        let scratch = Scratch::new(&format!("guard-value-{case}"));
        let store = scratch.join("clio.db");
        populated_store(&store, 1, 0);
        rusqlite::Connection::open(&store)
            .expect("open the store")
            .execute_batch(&format!(
                "CREATE TABLE odd (subject_id); INSERT INTO odd VALUES ({value})"
            ))
            .expect("plant the value");
        let id = "clio-20260927T000000Z-value001";
        let (id, _) = hand_built_archive(&scratch, &store, id, false, |_| {});

        assert_refused_as_unreadable(&scratch, &id, case);
        let (code, _, err) = run_json_in(&scratch, &["restore", &id, "--yes"]);
        assert_eq!(code, ExitCode::from(2), "{case}: {err}");
        assert!(err.contains("archive_corrupt"), "{case}: {err}");
    }
}

/// A Postgres archive is read from its dump members, so no server is needed.
#[test]
fn a_postgres_value_that_is_not_text_is_refused_by_verify() {
    let scratch = Scratch::new("guard-value-postgres");
    ensure_journal(&scratch);
    let salt = clio_compliance::tombstone_salt_at(&journal(&scratch)).expect("the salt");
    let staging = archives::Scratch::new("guard-value-postgres");
    let built = archives::build_postgres_archive(
        &staging,
        &[("items", &["bank_id", "subject_id"], b"demo\t\xff\n")],
        None,
        &salt,
    );
    let id = "clio-20260927T000000Z-value002";
    let backups = scratch.join("backups");
    std::fs::create_dir_all(&backups).expect("create the backup directory");
    let archive = backups.join(clio_backup::archive_file_name(id));
    std::fs::copy(&built.path, &archive).expect("place the archive");
    seed_copy_custody(&scratch, id, &archive);

    assert_refused_as_unreadable(&scratch, id, "postgres");
}

/// The archive is sound, and only this host cannot compare it, so the verdict
/// of earlier releases stays and the report says what was not checked.
#[test]
fn a_host_without_a_journal_keeps_the_verdict_and_creates_nothing() {
    let scratch = Scratch::new("guard-no-journal");
    let id = snapshot(&scratch, 1);
    std::fs::remove_file(journal(&scratch)).expect("remove the journal");
    std::fs::remove_file(salt(&scratch)).expect("remove the salt");

    let (code, report) = verify(&scratch, &id);

    assert_eq!(code, ExitCode::SUCCESS, "{report}");
    let guard = &report["restore_guard"];
    assert_eq!(guard["result"], "not_checked", "{report}");
    assert_eq!(guard["reason"], "the erasure journal is missing");
    assert_eq!(guard["denials"], Value::Null, "{report}");
    let (_, text, _) = run_in(&scratch, &["verify", &id], true);
    assert!(text.contains("restore guard not checked"), "{text}");
    assert!(!journal(&scratch).exists() && !salt(&scratch).exists());
}

#[test]
fn a_journal_without_its_salt_is_not_checked_and_gets_no_new_salt() {
    let scratch = Scratch::new("guard-no-salt");
    let id = snapshot(&scratch, 1);
    std::fs::remove_file(salt(&scratch)).expect("remove the salt");

    let (code, report) = verify(&scratch, &id);

    assert_eq!(code, ExitCode::SUCCESS, "{report}");
    let guard = &report["restore_guard"];
    assert_eq!(guard["result"], "not_checked", "{report}");
    assert_eq!(guard["reason"], "the erasure journal has no salt file");
    assert!(!salt(&scratch).exists(), "verify writes no salt");
}

#[test]
fn a_damaged_journal_is_not_checked() {
    let scratch = Scratch::new("guard-damaged");
    let id = snapshot(&scratch, 1);
    std::fs::write(journal(&scratch), "{").expect("damage the journal");

    let (code, report) = verify(&scratch, &id);

    assert_eq!(code, ExitCode::SUCCESS, "{report}");
    assert_eq!(
        report["restore_guard"]["reason"],
        "the erasure journal is damaged"
    );
}

#[cfg(unix)]
#[test]
fn a_journal_that_cannot_be_read_is_not_checked() {
    use std::os::unix::fs::PermissionsExt;
    if crate::backup_cli_fixtures_handmade::running_as_root() {
        return;
    }
    let scratch = Scratch::new("guard-unreadable");
    let id = snapshot(&scratch, 1);
    std::fs::set_permissions(journal(&scratch), std::fs::Permissions::from_mode(0o000))
        .expect("make the journal unreadable");

    let (code, report) = verify(&scratch, &id);

    assert_eq!(code, ExitCode::SUCCESS, "{report}");
    let guard = &report["restore_guard"];
    assert_eq!(guard["result"], "not_checked", "{report}");
    assert_eq!(
        guard["reason"],
        "the erasure journal could not be read: permission denied"
    );
}

#[test]
fn an_archive_that_fails_its_digests_is_not_compared() {
    let scratch = Scratch::new("guard-digest");
    let store = scratch.join("clio.db");
    populated_store(&store, 1, 0);
    let (id, _) = archive_with_wrong_digest(&scratch, &store);

    let (code, report) = verify(&scratch, &id);

    assert_eq!(code, ExitCode::from(1), "{report}");
    assert_eq!(report["restore_guard"]["result"], "not_checked", "{report}");
}

/// Only what the archive carries refuses it. A refusal that stops before the
/// members says nothing about them.
#[test]
fn only_a_refusal_of_the_archive_content_is_refused() {
    for refusal in [
        AuthorityRefusal::UnknownMember,
        AuthorityRefusal::DeniedSubject,
        AuthorityRefusal::UnprovenReference,
    ] {
        assert!(RestoreGuardCheck::from(refusal).is_refused(), "{refusal}");
    }
    for refusal in [
        AuthorityRefusal::ClaimOtherDeployment,
        AuthorityRefusal::ClaimNewerGeneration,
    ] {
        assert!(!RestoreGuardCheck::from(refusal).is_refused(), "{refusal}");
    }
    for refusal in [
        ClassifyRefusal::UnknownMember("extra".to_owned()),
        ClassifyRefusal::KeyStoreUnreadable,
    ] {
        assert!(RestoreGuardCheck::from(refusal).is_refused());
    }
    for refusal in [
        ClassifyRefusal::ArchiveMissingAuthority,
        ClassifyRefusal::SaltFingerprintMismatch,
        ClassifyRefusal::Io(AmError::new(ErrorCode::Internal, "no space")),
    ] {
        assert!(!RestoreGuardCheck::from(refusal).is_refused());
    }
}
