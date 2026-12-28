// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of how a restore tells a refusal
//! from a runtime failure when an error reaches its classifiers.
//!
//! ## Owns
//! - The class a raiser set, against the class an unmarked code implies
//! - The conditions of a restore guard that did not begin and of an archive
//!   that could not be classified
//!
//! ## Does not own
//! - The condition-to-code table and the other classifiers (see
//!   `backup_restore_exit_tests`)
//! - The real command's exit codes (see `backup_restore_cli_class_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on refusal against runtime failure.

use super::*;
use clio_compliance::{AuthorityRefusal, RestoreRefusal};
use std::io::ErrorKind;

#[test]
fn a_marked_refusal_is_a_refusal_whatever_its_code() {
    let held = AmError::refusal(ErrorCode::Internal, "another run holds the lock");

    assert_eq!(
        snapshot_failure(&held),
        RestoreFailure::PreRestoreSnapshotRefused
    );
    assert_eq!(swap_failure(&held), RestoreFailure::StoreSwapRefused);
    assert_eq!(
        postgres_load_failure(&held),
        RestoreFailure::PostgresLoadRefused
    );
    assert_eq!(
        snapshot_failure(&AmError::new(ErrorCode::Internal, "disk error")),
        RestoreFailure::PreRestoreSnapshotFailed,
        "an unmarked internal error is still the machine's condition"
    );
}

#[test]
fn a_guard_that_did_not_begin_is_a_refusal_only_when_something_refused() {
    let held = AmError::refusal(ErrorCode::InvalidArgument, "held");
    let broken = || AmError::new(ErrorCode::Internal, "I/O error");

    for refusal in [
        RestoreGuardRefusal::Authority(AuthorityRefusal::DeniedSubject),
        RestoreGuardRefusal::Authority(AuthorityRefusal::CurrentDamaged),
        RestoreGuardRefusal::Custody(RestoreRefusal::CopyDigestMismatch),
        RestoreGuardRefusal::Lock(held),
    ] {
        assert_eq!(
            guard_failure(&refusal),
            RestoreFailure::GuardRefused,
            "{refusal}"
        );
    }
    for refusal in [
        RestoreGuardRefusal::Lock(broken()),
        RestoreGuardRefusal::Authority(AuthorityRefusal::JournalUnreadable(
            ErrorKind::PermissionDenied,
        )),
        RestoreGuardRefusal::Event(broken()),
    ] {
        assert_eq!(
            guard_failure(&refusal),
            RestoreFailure::GuardFailed,
            "{refusal}"
        );
    }
}

#[test]
fn an_archive_is_blamed_only_for_its_own_content() {
    let io = |code| ClassifyRefusal::Io(AmError::new(code, "reading a member"));

    for code in [
        ErrorCode::Internal,
        ErrorCode::QuotaExceeded,
        ErrorCode::NotFound,
    ] {
        let built = crate::backup_restore_flow::classify_refusal(&io(code));
        assert_eq!(built.exit_code(), EXIT_OPERATIONAL.into(), "{code}");
        assert_eq!(built.hint(), None, "{code}: the archive is not damaged");
    }
    for refusal in [
        io(ErrorCode::ArchiveCorrupt),
        ClassifyRefusal::KeyMemberChanged,
    ] {
        let built = crate::backup_restore_flow::classify_refusal(&refusal);
        assert_eq!(built.exit_code(), EXIT_USAGE.into(), "{refusal}");
        assert_eq!(built.hint(), Some(HINT_ARCHIVE_DAMAGED), "{refusal}");
    }
    for refusal in [
        io(ErrorCode::ConfigCorrupt),
        ClassifyRefusal::ArchiveMissingAuthority,
        ClassifyRefusal::SaltFingerprintMismatch,
        ClassifyRefusal::KeyStoreUnreadable,
        ClassifyRefusal::UnknownMember("extra".to_owned()),
    ] {
        assert_eq!(
            classify_failure(&refusal),
            RestoreFailure::GuardRefused,
            "{refusal}"
        );
    }
}

#[test]
fn a_swap_refusal_and_a_swap_failure_map_apart() {
    let refused = AmError::new(ErrorCode::InvalidArgument, "an open handle");
    let failed = AmError::new(ErrorCode::Internal, "rename failed");

    assert_eq!(swap_failure(&refused), RestoreFailure::StoreSwapRefused);
    assert_eq!(exit_code_for(swap_failure(&refused)), EXIT_USAGE);
    assert_eq!(swap_failure(&failed), RestoreFailure::StoreSwapFailed);
    assert_eq!(exit_code_for(swap_failure(&failed)), EXIT_OPERATIONAL);
}

#[test]
fn a_postgres_load_refusal_and_a_load_failure_map_apart() {
    let failed = AmError::new(ErrorCode::Internal, "connection lost");

    for code in [ErrorCode::Forbidden, ErrorCode::InvalidArgument] {
        let refused = postgres_load_failure(&AmError::new(code, "refused"));
        assert_eq!(refused, RestoreFailure::PostgresLoadRefused);
        assert_eq!(exit_code_for(refused), EXIT_USAGE);
    }
    assert_eq!(
        postgres_load_failure(&failed),
        RestoreFailure::PostgresLoadFailed
    );
    assert_eq!(
        exit_code_for(postgres_load_failure(&failed)),
        EXIT_OPERATIONAL
    );
}
