// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the archive authority check: every
//! refusal in check order and the one passing case.
//!
//! ## Owns
//! - The in-memory journal fixtures and the check refusal assertions
//!
//! ## Does not own
//! - The journal model and operations tests (`erasure_journal_tests.rs`)
//! - The check itself (`archive_authority`)
//!
//! ## Boundary
//!
//! Tests here break when the archive authority check changes.
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the archive authority check.

use super::super::{DenialRecord, ErasureJournal, JournalState, SCHEMA_VERSION};
use super::{ArchiveClaim, AuthorityRefusal, MemberFacts, check_archive_authority};
use clio_types::ErrorCode;

/// An in-memory current state for the check tests.
fn current_of(deployment: &str, generation: u64, denied: &[&str]) -> JournalState {
    JournalState::Current(ErasureJournal {
        schema_version: SCHEMA_VERSION,
        deployment_id: deployment.to_owned(),
        generation,
        salt_fingerprint: Some("fp-live".to_owned()),
        denials: denied
            .iter()
            .map(|subject| DenialRecord {
                subject_hash: (*subject).to_owned(),
                bank: None,
                banks: Vec::new(),
            })
            .collect(),
    })
}

/// An archive claim for the check tests.
fn claim_of(deployment: &str, generation: u64) -> ArchiveClaim {
    ArchiveClaim {
        deployment_id: deployment.to_owned(),
        generation,
        salt_fingerprint: Some("fp-live".to_owned()),
    }
}

/// A content-free subject reference member.
fn reference(subject: &str) -> MemberFacts {
    MemberFacts::Reference {
        subject_hash: subject.to_owned(),
    }
}

/// A member carrying usable key material for a subject.
fn live_key(subject: &str) -> MemberFacts {
    MemberFacts::LiveKey {
        subject_hash: subject.to_owned(),
        bank: None,
    }
}

/// A member whose archive carries no key store to prove it content-free.
fn unproven_key(subject: &str) -> MemberFacts {
    MemberFacts::UnprovenKey {
        subject_hash: subject.to_owned(),
        bank: None,
    }
}

/// Run the check and require a refusal.
fn refuse(
    current: &JournalState,
    presented: Option<&JournalState>,
    claim: &ArchiveClaim,
) -> AuthorityRefusal {
    check_archive_authority(current, presented, claim, &[]).expect_err("the check must refuse")
}

/// Run the check against `current` as the presented authority, with a
/// deployment-a claim and `members`.
fn check_members(current: &JournalState, members: &[MemberFacts]) -> Result<(), AuthorityRefusal> {
    let claim = claim_of("deployment-a", 0);
    check_archive_authority(current, Some(current), &claim, members)
}
const DENIED_IO: std::io::ErrorKind = std::io::ErrorKind::PermissionDenied;
const UNREAD: JournalState = JournalState::Unreadable(DENIED_IO);
#[test]
fn check_refuses_an_absent_or_damaged_current_authority() {
    let claim = claim_of("deployment-a", 0);
    let missing = refuse(&JournalState::Missing, None, &claim);
    assert_eq!(missing, AuthorityRefusal::CurrentMissing);
    let damaged = refuse(&JournalState::Damaged, None, &claim);
    assert_eq!(damaged, AuthorityRefusal::CurrentDamaged);
    let unread = refuse(&UNREAD, None, &claim);
    assert_eq!(unread, AuthorityRefusal::JournalUnreadable(DENIED_IO));
}

#[test]
fn check_refuses_a_missing_or_damaged_presented_authority() {
    let current = current_of("deployment-a", 1, &[]);
    let claim = claim_of("deployment-a", 0);
    let absent = refuse(&current, None, &claim);
    assert_eq!(absent, AuthorityRefusal::PresentedMissing);
    let damaged = refuse(&current, Some(&JournalState::Damaged), &claim);
    assert_eq!(damaged, AuthorityRefusal::PresentedDamaged);
    let unread = refuse(&current, Some(&UNREAD), &claim);
    assert_eq!(unread, AuthorityRefusal::JournalUnreadable(DENIED_IO));
}

#[test]
fn check_refuses_an_authority_from_another_deployment() {
    let current = current_of("deployment-a", 1, &[]);
    let presented = current_of("deployment-b", 1, &[]);
    let refusal = refuse(&current, Some(&presented), &claim_of("deployment-a", 0));
    assert_eq!(refusal, AuthorityRefusal::PresentedOtherDeployment);
}

#[test]
fn check_refuses_a_known_older_presented_authority() {
    let current = current_of("deployment-a", 2, &[]);
    let older = current_of("deployment-a", 1, &[]);
    let refusal = refuse(&current, Some(&older), &claim_of("deployment-a", 1));
    assert_eq!(refusal, AuthorityRefusal::PresentedOlderGeneration);
}

#[test]
fn check_refuses_a_presented_authority_ahead_of_the_live_one() {
    let current = current_of("deployment-a", 1, &[]);
    let ahead = current_of("deployment-a", 2, &[]);
    let refusal = refuse(&current, Some(&ahead), &claim_of("deployment-a", 1));
    assert_eq!(refusal, AuthorityRefusal::PresentedNewerGeneration);
}

#[test]
fn check_refuses_a_fresh_journal_for_an_archive_of_another_deployment() {
    let fresh = current_of("fresh-deployment", 0, &[]);
    let claim = claim_of("old-deployment", 1);
    let refusal = refuse(&fresh, Some(&fresh), &claim);
    assert_eq!(refusal, AuthorityRefusal::ClaimOtherDeployment);
}

#[test]
fn check_refuses_a_claim_from_a_newer_generation() {
    let current = current_of("deployment-a", 1, &[]);
    let claim = claim_of("deployment-a", 2);
    let refusal = refuse(&current, Some(&current), &claim);
    assert_eq!(refusal, AuthorityRefusal::ClaimNewerGeneration);
}

#[test]
fn check_refuses_a_salt_fingerprint_mismatch() {
    let current = current_of("deployment-a", 1, &[]);
    let claim = ArchiveClaim {
        deployment_id: "deployment-a".to_owned(),
        generation: 1,
        salt_fingerprint: Some("other-fingerprint".to_owned()),
    };
    let refusal = refuse(&current, Some(&current), &claim);
    assert_eq!(refusal, AuthorityRefusal::SaltFingerprintMismatch);
}

#[test]
fn check_refuses_an_absent_salt_fingerprint() {
    // A missing fingerprint on the archive fails closed, even when the live
    // authority carries one.
    let current = current_of("deployment-a", 1, &[]);
    let claim = ArchiveClaim {
        deployment_id: "deployment-a".to_owned(),
        generation: 1,
        salt_fingerprint: None,
    };
    let refusal = refuse(&current, Some(&current), &claim);
    assert_eq!(refusal, AuthorityRefusal::SaltFingerprintMismatch);
}

#[test]
fn check_refuses_a_live_key_for_a_denied_subject() {
    let current = current_of("deployment-a", 1, &["subject-a"]);
    let members = [MemberFacts::None, live_key("subject-a")];
    let refusal = check_members(&current, &members);
    assert_eq!(refusal, Err(AuthorityRefusal::DeniedSubject));
}

#[test]
fn check_allows_a_content_free_reference_to_a_denied_subject() {
    // A destroyed key slot, a tombstone, or a ciphertext row without a usable
    // DEK cannot make the erased content readable again, so a backup taken
    // after the erasure restores.
    let current = current_of("deployment-a", 1, &["subject-a"]);
    let members = [MemberFacts::None, reference("subject-a")];
    let outcome = check_members(&current, &members);
    assert_eq!(outcome, Ok(()));
}

#[test]
fn check_refuses_an_unproven_reference_to_a_denied_subject() {
    // Without a key member the restore cannot show the reference unreadable, so
    // the archive refuses even though the record it carries is content-free.
    let current = current_of("deployment-a", 1, &["subject-a"]);
    let members = [MemberFacts::None, unproven_key("subject-a")];
    let refusal = check_members(&current, &members);
    assert_eq!(refusal, Err(AuthorityRefusal::UnprovenReference));
}

#[test]
fn check_passes_an_unproven_reference_to_an_un_denied_subject() {
    let current = current_of("deployment-a", 1, &["subject-a"]);
    let members = [unproven_key("subject-b")];
    let outcome = check_members(&current, &members);
    assert_eq!(outcome, Ok(()));
}

/// A denial refuses the members of the slot it names, and a denial of the shared
/// slot also refuses the members of each bank it lists.
#[test]
fn check_matches_a_member_by_the_bank_of_its_slot() {
    // The denied bank, the banks the denial lists, the bank of the member, and
    // whether the check refuses.
    for (denied, listed, member, refused) in [
        (Some("bank-a"), "bank-a", Some("bank-a"), true),
        (Some("bank-a"), "bank-a", Some("bank-b"), false),
        (Some("bank-a"), "bank-a", None, false),
        (None, "bank-a", None, true),
        (None, "bank-a", Some("bank-a"), true),
        (None, "bank-a", Some("bank-b"), false),
    ] {
        let mut current = current_of("deployment-a", 1, &["denied"]);
        let JournalState::Current(journal) = &mut current else {
            panic!("expected a current journal");
        };
        journal.denials[0].bank = denied.map(str::to_owned);
        journal.denials[0].banks = vec![listed.to_owned()];
        let subject_hash = "denied".to_owned();
        let bank = member.map(str::to_owned);
        for (fact, refusal) in [
            (
                MemberFacts::LiveKey {
                    subject_hash: subject_hash.clone(),
                    bank: bank.clone(),
                },
                AuthorityRefusal::DeniedSubject,
            ),
            (
                MemberFacts::PlainContent {
                    subject_hash: subject_hash.clone(),
                    bank: bank.clone(),
                },
                AuthorityRefusal::DeniedSubject,
            ),
            (
                MemberFacts::UnprovenKey { subject_hash, bank },
                AuthorityRefusal::UnprovenReference,
            ),
        ] {
            let expected = if refused { Err(refusal) } else { Ok(()) };
            assert_eq!(
                check_members(&current, std::slice::from_ref(&fact)),
                expected,
                "denial of {denied:?} listing {listed}, member {fact:?}"
            );
        }
    }
}

#[test]
fn check_refuses_an_unknown_member() {
    let current = current_of("deployment-a", 1, &[]);
    let refusal = check_members(&current, &[MemberFacts::Unknown]);
    assert_eq!(refusal, Err(AuthorityRefusal::UnknownMember));
}

#[test]
fn check_passes_a_same_deployment_archive_without_denied_references() {
    let current = current_of("deployment-a", 2, &["subject-a"]);
    let members = [MemberFacts::None, reference("subject-b")];
    let outcome = check_members(&current, &members);
    assert_eq!(outcome, Ok(()), "only proved absence passes");
    let JournalState::Current(journal) = &current else {
        panic!("expected a current journal");
    };
    assert!(!journal.denies_slot("subject-b", None), "still readable");
}

/// Every refusal's code and rendered text, in variant order: (refusal, code, text).
#[rustfmt::skip]
#[test]
fn authority_refusal_codes_and_texts_are_stable() {
    use AuthorityRefusal as R;
    use ErrorCode as E;
    for (refusal, code, text) in [
        (R::CurrentMissing, E::NotFound, "the erasure journal is missing"),
        (R::CurrentDamaged, E::ConfigCorrupt, "the erasure journal is damaged"),
        (R::JournalUnreadable(DENIED_IO), E::Internal, "the erasure journal could not be read: permission denied"),
        (R::PresentedMissing, E::NotFound, "no authority was presented with the archive"),
        (R::PresentedDamaged, E::ConfigCorrupt, "the presented authority is damaged"),
        (R::PresentedOtherDeployment, E::Forbidden, "the presented authority is another deployment's"),
        (R::PresentedOlderGeneration, E::Forbidden, "the presented authority is older than the live one"),
        (R::PresentedNewerGeneration, E::Forbidden, "the presented authority is newer than the live one"),
        (R::ClaimOtherDeployment, E::Forbidden, "the archive claims another deployment"),
        (R::ClaimNewerGeneration, E::Forbidden, "the archive claims a generation newer than the live authority's"),
        (R::SaltFingerprintMismatch, E::Forbidden, "the archive's subject-salt fingerprint does not match the live authority's"),
        (R::UnknownMember, E::ConfigCorrupt, "an archive member cannot be classified"),
        (R::DeniedSubject, E::Forbidden, "an archive member carries usable key material for a currently denied subject"),
        (R::UnprovenReference, E::Forbidden, "an archive member references a currently denied subject and the archive carries no key store to prove it unreadable"),
    ] {
        assert_eq!(refusal.code(), code, "{refusal:?}");
        assert_eq!(refusal.to_string(), text, "{refusal:?}");
    }
}

#[test]
fn check_refuses_plaintext_content_of_a_denied_subject_whatever_the_key_state() {
    let current = current_of("deployment-a", 0, &["denied"]);
    let plain = |subject: &str| MemberFacts::PlainContent {
        subject_hash: subject.to_owned(),
        bank: None,
    };
    assert_eq!(
        check_members(&current, &[plain("denied")]),
        Err(AuthorityRefusal::DeniedSubject)
    );
    assert_eq!(check_members(&current, &[plain("kept")]), Ok(()));
}

/// A journal whose last denial is of the bank's own slot for the subject, at
/// the journal's current generation.
fn bank_denial_of(deployment: &str, generation: u64, bank: &str, subject: &str) -> JournalState {
    JournalState::Current(ErasureJournal {
        schema_version: SCHEMA_VERSION,
        deployment_id: deployment.to_owned(),
        generation,
        salt_fingerprint: Some("fp-live".to_owned()),
        denials: vec![DenialRecord {
            subject_hash: subject.to_owned(),
            bank: Some(bank.to_owned()),
            banks: vec![bank.to_owned()],
        }],
    })
}

/// An unowned sync copy of one bank, readable through the given subjects.
fn unowned_copy(bank: &str, subjects: &[&str]) -> MemberFacts {
    MemberFacts::UnownedCopy {
        bank: bank.to_owned(),
        subjects: Some(
            subjects
                .iter()
                .map(|subject| (*subject).to_owned())
                .collect(),
        ),
    }
}

/// A copy with no recorded owner can be content of any subject of its bank, so
/// a denial of the bank refuses one the archive can make readable whatever the
/// denial's generation: an archive taken after the erasure claims it too, and
/// the copy the erasure never reached would hold the subject's content.
#[test]
fn check_refuses_a_readable_unowned_copy_of_a_denied_bank_whatever_the_denials_generation() {
    let current = bank_denial_of("deployment-a", 1, "bank-a", "denied");
    let claim = claim_of("deployment-a", 1);
    assert_eq!(
        check_archive_authority(
            &current,
            Some(&current),
            &claim,
            &[unowned_copy("bank-a", &["denied"])]
        ),
        Err(AuthorityRefusal::DeniedSubject)
    );
}

/// The refusal needs a denial that reaches the copy's bank and a usable key
/// of the denied subject the archive carries.
#[test]
fn check_passes_an_unowned_copy_beyond_the_denial_or_without_a_usable_key() {
    let current = bank_denial_of("deployment-a", 1, "bank-a", "denied");
    let claim = claim_of("deployment-a", 1);
    assert_eq!(
        check_archive_authority(
            &current,
            Some(&current),
            &claim,
            &[unowned_copy("bank-b", &["denied"])]
        ),
        Ok(()),
        "the denial does not reach the copy's bank"
    );
    assert_eq!(
        check_archive_authority(
            &current,
            Some(&current),
            &claim,
            &[unowned_copy("bank-a", &["kept"])]
        ),
        Ok(()),
        "the archive holds no usable key of the denied subject"
    );
}

/// A denial of the shared slot confirmed for the bank reaches the copy too.
#[test]
fn check_refuses_a_readable_unowned_copy_under_a_shared_denial_of_its_bank() {
    let mut current = current_of("deployment-a", 1, &["denied"]);
    let JournalState::Current(journal) = &mut current else {
        panic!("expected a current journal");
    };
    journal.denials[0].banks = vec!["bank-a".to_owned()];
    let claim = claim_of("deployment-a", 1);
    assert_eq!(
        check_archive_authority(
            &current,
            Some(&current),
            &claim,
            &[unowned_copy("bank-a", &["denied"])]
        ),
        Err(AuthorityRefusal::DeniedSubject)
    );
}

/// Without a key member the restore makes nothing readable, so an older
/// denial still leaves the copy alone and a newer one refuses as an unproven
/// reference.
#[test]
fn an_unowned_copy_without_a_key_member_refuses_only_a_newer_denial() {
    let none = |bank: &str| MemberFacts::UnownedCopy {
        bank: bank.to_owned(),
        subjects: None,
    };
    let current = bank_denial_of("deployment-a", 1, "bank-a", "denied");
    let taken_after = claim_of("deployment-a", 1);
    assert_eq!(
        check_archive_authority(&current, Some(&current), &taken_after, &[none("bank-a")]),
        Ok(())
    );
    let taken_before = claim_of("deployment-a", 0);
    assert_eq!(
        check_archive_authority(&current, Some(&current), &taken_before, &[none("bank-a")]),
        Err(AuthorityRefusal::UnprovenReference)
    );
}
