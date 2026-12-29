// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the failure-closed authority check a restore
//! runs: what an incoming archive claims about the authority it was made under,
//! what each member shows about subject references, and the refuse-or-pass rule
//! against the live erasure journal.
//!
//! ## Owns
//! - `ArchiveClaim` and `MemberFacts`, the archive's inputs to the check
//! - `AuthorityRefusal` and `check_archive_authority`
//! - The check's tests (`archive_authority_tests`)
//!
//! ## Does not own
//! - The journal model, its operations, and its durable file (`erasure_journal`
//!   owns those)
//! - Reading an archive's members (`clio-backup` and the restore classifier own
//!   that)
//!
//! ## Boundary
//!
//! Changes to the refuse-or-pass rules should normally require changes here.
//! Changes to how the journal is stored or loaded should not.
//!
//! Keep this module focused on the archive authority check.

use super::JournalState;
use clio_types::ErrorCode;
use std::collections::BTreeSet;

/// What an incoming archive records about the authority it was made under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveClaim {
    /// The deployment identity the archive was made under.
    pub deployment_id: String,
    /// The authority generation the archive was made under.
    pub generation: u64,
    /// The fingerprint of the salt the archive's member subject ids were hashed
    /// under, or `None` for an archive written before the field existed.
    pub salt_fingerprint: Option<String>,
}

/// What one archive member shows about subject references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberFacts {
    /// The member proved to hold no subject reference.
    None,
    /// The member references a subject through a content-free record — a
    /// destroyed key slot, a tombstone, or a ciphertext row without a usable
    /// DEK. Restoring a content-free record cannot make the subject's content
    /// readable, so a content-free reference to a denied subject is allowed.
    Reference {
        /// The referenced subject key's deployment-wide identity.
        subject_hash: String,
    },
    /// The member carries usable key material for a subject, so restoring it
    /// would make that subject's content readable. A usable key for a denied
    /// subject refuses the archive.
    LiveKey {
        /// The referenced subject key's deployment-wide identity.
        subject_hash: String,
        /// The bank the key serves, or `None` for the shared slot.
        bank: Option<String>,
    },
    /// The member carries a subject's content in plaintext, so restoring it
    /// would make that content readable whatever the key state. Plaintext
    /// content of a denied subject refuses the archive.
    PlainContent {
        /// The owning subject's deployment-wide identity.
        subject_hash: String,
        /// The bank of the content, or `None` for the shared slot.
        bank: Option<String>,
    },
    /// The member references a subject, and the archive carries no key member,
    /// so the restore leaves the target's key store in place and nothing proves
    /// the reference content-free. A reference to a denied subject refuses.
    UnprovenKey {
        /// The referenced subject key's deployment-wide identity.
        subject_hash: String,
        /// The bank of the reference, or `None` for the shared slot.
        bank: Option<String>,
    },
    /// The member carries a sync copy that holds content and records no owner,
    /// so it can be content of any subject of its bank. A denial that reaches
    /// the bank refuses one the archive can make readable, whatever the
    /// denial's generation: an erasure blanks such copies in the banks it
    /// covers, but a copy it never reached stays. Without a key member nothing
    /// becomes readable, and only a denial recorded after the archive was
    /// taken refuses one.
    UnownedCopy {
        /// The bank of the copy.
        bank: String,
        /// The subjects the archive holds a usable key of, or `None` when it
        /// carries no key member to tell.
        subjects: Option<BTreeSet<String>>,
    },
    /// The member carries a persona row or an attribute value of a bank. Such a row
    /// names no subject. A marker recorded after the archive was taken refuses it,
    /// because every erasure that takes the rows of a bank records one.
    BankValues {
        /// The marker of the bank, from [`crate::erased_bank_values_hash`].
        marker: String,
    },
    /// The member cannot be classified.
    Unknown,
}

/// Why the authority check refused a restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityRefusal {
    /// The live journal is missing.
    CurrentMissing,
    /// The live journal is damaged.
    CurrentDamaged,
    /// The file system could not read a journal, so its content is unknown. This
    /// is a failure of the host, not a refusal of the archive.
    JournalUnreadable(std::io::ErrorKind),
    /// No authority was presented with the archive.
    PresentedMissing,
    /// The presented authority is damaged.
    PresentedDamaged,
    /// The presented authority belongs to another deployment.
    PresentedOtherDeployment,
    /// The presented authority is older than the live one: a known-old copy.
    PresentedOlderGeneration,
    /// The presented authority is newer than the live one, so it cannot be the live authority.
    PresentedNewerGeneration,
    /// The archive claims another deployment, so a fresh empty journal cannot validate it.
    ClaimOtherDeployment,
    /// The archive claims a generation newer than the live authority's.
    ClaimNewerGeneration,
    /// The archive's salt fingerprint is absent or differs from the live authority's.
    SaltFingerprintMismatch,
    /// A member cannot be classified, so its subject membership is unknown.
    UnknownMember,
    /// A member carries usable key material for a subject the live authority denies.
    DeniedSubject,
    /// A member references a subject the live authority denies, and the archive
    /// carries no key member to prove the reference content-free.
    UnprovenReference,
    /// A member carries persona rows or attribute values of a bank whose rows an
    /// erasure took after the archive was made.
    ErasedBankValues,
}

impl AuthorityRefusal {
    /// The refusal's stable code in the crate's error vocabulary.
    #[must_use]
    pub const fn code(self) -> ErrorCode {
        match self {
            Self::CurrentMissing | Self::PresentedMissing => ErrorCode::NotFound,
            Self::CurrentDamaged | Self::PresentedDamaged | Self::UnknownMember => {
                ErrorCode::ConfigCorrupt
            }
            Self::JournalUnreadable(_) => ErrorCode::Internal,
            Self::PresentedOtherDeployment
            | Self::PresentedOlderGeneration
            | Self::PresentedNewerGeneration
            | Self::ClaimOtherDeployment
            | Self::ClaimNewerGeneration
            | Self::SaltFingerprintMismatch
            | Self::DeniedSubject
            | Self::UnprovenReference
            | Self::ErasedBankValues => ErrorCode::Forbidden,
        }
    }
}

impl std::fmt::Display for AuthorityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::JournalUnreadable(kind) => {
                return write!(f, "the erasure journal could not be read: {kind}");
            }
            Self::CurrentMissing => "the erasure journal is missing",
            Self::CurrentDamaged => "the erasure journal is damaged",
            Self::PresentedMissing => "no authority was presented with the archive",
            Self::PresentedDamaged => "the presented authority is damaged",
            Self::PresentedOtherDeployment => "the presented authority is another deployment's",
            Self::PresentedOlderGeneration => "the presented authority is older than the live one",
            Self::PresentedNewerGeneration => "the presented authority is newer than the live one",
            Self::ClaimOtherDeployment => "the archive claims another deployment",
            Self::ClaimNewerGeneration => {
                "the archive claims a generation newer than the live authority's"
            }
            Self::SaltFingerprintMismatch => {
                "the archive's subject-salt fingerprint does not match the live authority's"
            }
            Self::UnknownMember => "an archive member cannot be classified",
            Self::DeniedSubject => {
                "an archive member carries usable key material for a currently denied subject"
            }
            Self::UnprovenReference => {
                "an archive member references a currently denied subject and the archive carries \
                 no key store to prove it unreadable"
            }
            Self::ErasedBankValues => {
                "an archive member carries persona or attribute rows of a bank whose rows an \
                 erasure took after the archive was made"
            }
        })
    }
}

impl std::error::Error for AuthorityRefusal {}

/// Run the failure-closed authority check for restoring `members` under the
/// live `current` authority, the same authority `presented` with the archive,
/// and what the archive itself `claim`s.
///
/// The check passes only when the live authority is current, the presented
/// authority is that same live authority (same deployment, same generation),
/// the archive claims that deployment at no newer a generation, the archive's
/// subject-salt fingerprint matches the live authority's, and no member either
/// carries usable key material for a denied subject, references one without a
/// key store that could prove the reference content-free, or cannot be
/// classified. Content-free references to a denied subject — a destroyed key
/// slot, a tombstone, or a ciphertext row without a usable DEK — do not refuse:
/// they carry nothing that could make the erased content readable again, which
/// is why a backup taken from a store after its erasure can be restored. A
/// member names the bank of its key slot or the shared slot, and a denial
/// matches it by [`super::ErasureJournal::denies_bank`].
///
/// # Errors
/// The [`AuthorityRefusal`] naming the first refusal, in check order.
pub fn check_archive_authority(
    current: &JournalState,
    presented: Option<&JournalState>,
    claim: &ArchiveClaim,
    members: &[MemberFacts],
) -> Result<(), AuthorityRefusal> {
    let current = match current {
        JournalState::Current(journal) => journal,
        JournalState::Missing => return Err(AuthorityRefusal::CurrentMissing),
        JournalState::Damaged => return Err(AuthorityRefusal::CurrentDamaged),
        JournalState::Unreadable(kind) => return Err(AuthorityRefusal::JournalUnreadable(*kind)),
    };
    let presented = match presented {
        Some(JournalState::Current(journal)) => journal,
        Some(JournalState::Damaged) => return Err(AuthorityRefusal::PresentedDamaged),
        Some(JournalState::Unreadable(kind)) => {
            return Err(AuthorityRefusal::JournalUnreadable(*kind));
        }
        None | Some(JournalState::Missing) => return Err(AuthorityRefusal::PresentedMissing),
    };
    if presented.deployment_id != current.deployment_id {
        return Err(AuthorityRefusal::PresentedOtherDeployment);
    }
    if presented.generation < current.generation {
        return Err(AuthorityRefusal::PresentedOlderGeneration);
    }
    if presented.generation > current.generation {
        return Err(AuthorityRefusal::PresentedNewerGeneration);
    }
    if claim.deployment_id != current.deployment_id {
        return Err(AuthorityRefusal::ClaimOtherDeployment);
    }
    if claim.generation > current.generation {
        return Err(AuthorityRefusal::ClaimNewerGeneration);
    }
    // The salt that hashed the archive's subject ids must be the salt the live
    // authority recorded, or the recorded hashes are not comparable. An absent
    // fingerprint on either side fails closed.
    if claim.salt_fingerprint.is_none() || claim.salt_fingerprint != current.salt_fingerprint {
        return Err(AuthorityRefusal::SaltFingerprintMismatch);
    }
    for member in members {
        match member {
            // A content-free record cannot make the subject's content readable
            // again, so it is safe to restore even when the subject is denied.
            MemberFacts::None | MemberFacts::Reference { .. } => {}
            MemberFacts::Unknown => return Err(AuthorityRefusal::UnknownMember),
            MemberFacts::LiveKey { subject_hash, bank }
            | MemberFacts::PlainContent { subject_hash, bank } => {
                if current.denies_bank(subject_hash, bank.as_deref()) {
                    return Err(AuthorityRefusal::DeniedSubject);
                }
            }
            MemberFacts::UnprovenKey { subject_hash, bank } => {
                if current.denies_bank(subject_hash, bank.as_deref()) {
                    return Err(AuthorityRefusal::UnprovenReference);
                }
            }
            MemberFacts::BankValues { marker } => {
                let newer = current.denials_after(claim.generation);
                if newer.iter().any(|record| record.subject_hash == *marker) {
                    return Err(AuthorityRefusal::ErasedBankValues);
                }
            }
            MemberFacts::UnownedCopy { bank, subjects } => {
                let mut newer = current
                    .denials_after(claim.generation)
                    .iter()
                    .filter(|record| record.covers(Some(bank)));
                match subjects {
                    // A copy with no recorded owner can be content of any
                    // subject of its bank. A denial that reaches the bank
                    // refuses one the archive can make readable, whatever its
                    // generation: an erasure blanks such copies in the banks it
                    // covers, but a copy it never reached stays, and restoring
                    // the archive's usable key of the denied subject would make
                    // that copy readable again.
                    Some(usable)
                        if current.denials.iter().any(|record| {
                            record.covers(Some(bank)) && usable.contains(&record.subject_hash)
                        }) =>
                    {
                        return Err(AuthorityRefusal::DeniedSubject);
                    }
                    None if newer.next().is_some() => {
                        return Err(AuthorityRefusal::UnprovenReference);
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "archive_authority_bank_values_tests.rs"]
mod archive_authority_bank_values_tests;

#[cfg(test)]
#[path = "archive_authority_tests.rs"]
mod archive_authority_tests;
