// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which archive with persona or
//! attribute rows of a bank a restore refuses.
//!
//! ## Owns
//! - A marker recorded before, and after, the archive was taken
//!
//! ## Does not own
//! - The other facts of an archive member (`archive_authority_tests`)
//! - Which members hold such rows (the restore caller)
//!
//! ## Boundary
//!
//! Tests here break when an archive that is older than the erasure of its rows is
//! accepted, or when a later one is refused.
//!
//! Test-only. Never compiled into production builds.

use super::{ArchiveClaim, AuthorityRefusal, MemberFacts, check_archive_authority};
use crate::erasure_journal::{DenialRecord, ErasureJournal, JournalState, SCHEMA_VERSION};
use clio_types::ErrorCode;

/// Entries 1 to 3 of the journal: a marker, a denial, the marker of another bank.
#[test]
fn check_refuses_bank_rows_only_for_a_marker_newer_than_the_archive() {
    let entry = |hash: &str| DenialRecord {
        subject_hash: hash.to_owned(),
        bank: None,
        banks: Vec::new(),
    };
    let current = JournalState::Current(ErasureJournal {
        schema_version: SCHEMA_VERSION,
        deployment_id: "deployment-a".to_owned(),
        generation: 3,
        salt_fingerprint: Some("fp-live".to_owned()),
        denials: ["marker-a", "subject", "marker-b"].map(entry).to_vec(),
    });
    let check = |marker: &str, generation| {
        let member = MemberFacts::BankValues {
            marker: marker.to_owned(),
        };
        let claim = ArchiveClaim {
            deployment_id: "deployment-a".to_owned(),
            generation,
            salt_fingerprint: Some("fp-live".to_owned()),
        };
        check_archive_authority(&current, Some(&current), &claim, &[member])
    };
    let refused = AuthorityRefusal::ErasedBankValues;

    assert_eq!(check("marker-a", 0), Err(refused));
    assert_eq!(check("marker-a", 1), Ok(()), "taken after the erasure");
    assert_eq!(check("marker-b", 2), Err(refused));
    assert_eq!(check("marker-c", 0), Ok(()), "a bank no erasure took");
    assert_eq!(refused.code(), ErrorCode::Forbidden);
    assert!(refused.to_string().contains("persona or attribute rows"));
}
