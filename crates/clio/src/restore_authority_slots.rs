// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for resolving which key slot of an archive holds
//! the content of one bank and subject, and for turning the references an
//! archive member carries into membership facts under that slot.
//!
//! ## Owns
//! - `KeySlots`: the usable slots and the slot each bank and subject uses
//! - `KeySlots::facts` and `KeySlots::plain_content_facts`
//!
//! ## Does not own
//! - Reading the archive (`restore_authority_sqlite` and
//!   `restore_authority_dump` own that)
//! - The rule that matches a fact against a denial (`clio-compliance` owns
//!   `ErasureJournal::denies_bank`)
//!
//! ## Boundary
//!
//! Changes to which slot an archived reference depends on should normally
//! require changes here. Changes to the authority rules should not.
//!
//! Keep this module focused on the key slots of one archive.

use clio_compliance::MemberFacts;
use clio_store::{
    CopyOwner, ERASED_SYNC_PAYLOAD, REFUSED_SYNC_PAYLOAD, dead_letter_subjects, sha256_hex,
};
use std::collections::{BTreeMap, BTreeSet};

/// The distinct values of `N` columns of one table. A value is `None` when it
/// is NULL or when the table has no such column.
pub(super) type Rows<const N: usize> = BTreeSet<[Option<String>; N]>;

/// One subject an archive names: the bank of the content, and the salted hash
/// of the subject id. `None` is the shared slot of the subject.
pub(super) type Reference = (Option<String>, String);

/// The key slots of one archive, each by the salted hash of its name. A shared
/// slot is named by the subject id, so its hash is the subject hash.
pub(super) struct KeySlots {
    /// The slots that hold a usable key, or `None` when the archive carries no
    /// key member and so proves nothing about a key.
    live: Option<BTreeSet<String>>,
    /// The slot of its own that a bank has for a subject hash.
    own: BTreeMap<(String, String), String>,
}

impl KeySlots {
    /// The slots of an archive whose usable slots are `live` and whose
    /// `subject_bank_keys` rows are `rows`: bank id, subject id, slot.
    pub(super) fn new(salt: &[u8], live: Option<BTreeSet<String>>, rows: Rows<3>) -> Self {
        let own = rows
            .into_iter()
            .filter_map(|[bank, subject, slot]| Some((bank?, subject?, slot?)))
            .filter(|(_, subject, slot)| subject != slot)
            .map(|(bank, subject, slot)| {
                ((bank, sha256_hex(salt, &subject)), sha256_hex(salt, &slot))
            })
            .collect();
        Self { live, own }
    }

    /// The banks and subjects that have `slot` as a slot of their own.
    pub(super) fn owners(&self) -> BTreeMap<&str, Vec<Reference>> {
        let mut owners: BTreeMap<&str, Vec<Reference>> = BTreeMap::new();
        for ((bank, subject_hash), slot) in &self.own {
            owners
                .entry(slot)
                .or_default()
                .push((Some(bank.clone()), subject_hash.clone()));
        }
        owners
    }

    /// The slot `reference` depends on: the slot of its own the bank has, else
    /// the shared slot.
    fn slot<'a>(&'a self, (bank, subject_hash): &'a Reference) -> &'a str {
        bank.as_ref()
            .and_then(|bank| self.own.get(&(bank.clone(), subject_hash.clone())))
            .unwrap_or(subject_hash)
    }

    /// `references`, and the shared slot of each one that depends on it, so a
    /// denial of the bank and a denial of the shared slot both reach it.
    fn denial_scopes(&self, references: BTreeSet<Reference>) -> BTreeSet<Reference> {
        let shared: Vec<Reference> = references
            .iter()
            .filter(|reference| self.slot(reference) == reference.1)
            .map(|(_, subject_hash)| (None, subject_hash.clone()))
            .collect();
        references.into_iter().chain(shared).collect()
    }

    /// One fact per reference, or [`MemberFacts::None`] when there is none. A
    /// reference is a live key when the slot it depends on holds a usable key,
    /// and an unproven key when the archive carries no key member. Every other
    /// one is the content-free [`MemberFacts::Reference`].
    pub(super) fn facts(&self, references: BTreeSet<Reference>) -> Vec<MemberFacts> {
        if references.is_empty() {
            return vec![MemberFacts::None];
        }
        self.denial_scopes(references)
            .into_iter()
            .map(|reference| {
                let usable = self
                    .live
                    .as_ref()
                    .map(|live| live.contains(self.slot(&reference)));
                let (bank, subject_hash) = reference;
                match usable {
                    None => MemberFacts::UnprovenKey { subject_hash, bank },
                    Some(true) => MemberFacts::LiveKey { subject_hash, bank },
                    Some(false) => MemberFacts::Reference { subject_hash },
                }
            })
            .collect()
    }

    /// One [`MemberFacts::PlainContent`] per distinct bank and subject that own
    /// a stored sync copy, by the rules the erasure blanks with: the plaintext
    /// content of a dead-letter envelope ([`dead_letter_subjects`]) and the
    /// owner a row records ([`CopyOwner`]).
    ///
    /// `rows` are the bank id, the owner, and the envelope of each copy. A dead
    /// letter counts for the bank that keeps it and for the bank its change was
    /// written for, as the sync apply path counts it.
    ///
    /// An envelope that still holds content and gives no subject either way adds
    /// the fact of [`Self::unowned_facts`] for the same banks.
    pub(super) fn plain_content_facts(&self, salt: &[u8], rows: Rows<3>) -> Vec<MemberFacts> {
        let mut references = BTreeSet::new();
        let mut unowned = BTreeSet::new();
        for [bank, owner, envelope] in rows {
            let envelope = envelope.unwrap_or_default();
            let written_for = serde_json::from_str::<serde_json::Value>(&envelope)
                .ok()
                .and_then(|change| Some(change.get("bank")?.as_str()?.to_owned()));
            let owned = known_owner(owner.as_deref());
            let mut subjects = dead_letter_subjects(&envelope);
            if owned.is_none() && subjects.is_empty() && holds_content(&envelope) {
                unowned.extend(bank.iter().chain(&written_for).cloned());
            }
            subjects.extend(owned.unwrap_or_default().subjects);
            for subject in subjects {
                let subject_hash = sha256_hex(salt, &subject);
                if written_for.is_some() {
                    references.insert((written_for.clone(), subject_hash.clone()));
                }
                references.insert((bank.clone(), subject_hash));
            }
        }
        self.denial_scopes(references)
            .into_iter()
            .map(|(bank, subject_hash)| MemberFacts::PlainContent { subject_hash, bank })
            .chain(self.unowned_facts(unowned))
            .collect()
    }

    /// One [`MemberFacts::UnownedCopy`] per bank that keeps a sync copy with
    /// content and no known owner.
    pub(super) fn unowned_facts(&self, banks: BTreeSet<String>) -> Vec<MemberFacts> {
        let subjects: Option<BTreeSet<String>> = self.live.as_ref().map(|live| {
            let own = self.own.iter().filter(|(_, slot)| live.contains(*slot));
            own.map(|((_, subject_hash), _)| subject_hash)
                .chain(live)
                .cloned()
                .collect()
        });
        banks
            .into_iter()
            .map(|bank| MemberFacts::UnownedCopy {
                bank,
                subjects: subjects.clone(),
            })
            .collect()
    }
}

/// Whether a stored sync payload is more than the marker of a blanked one.
pub(super) fn holds_content(payload: &str) -> bool {
    !["", ERASED_SYNC_PAYLOAD, REFUSED_SYNC_PAYLOAD].contains(&payload)
}

/// The owner one row records, or `None` when it does not tell whose the copy is:
/// it records none, or it names items alone, whose subject the node that stored
/// the copy did not know.
fn known_owner(column: Option<&str>) -> Option<CopyOwner> {
    CopyOwner::decode(column).filter(|owner| !owner.subjects.is_empty() || owner.items.is_empty())
}

/// The bank of one journal row that holds content, when [`known_owner`] gives no
/// owner. The columns are the bank id, the owner, and the kind of the change; a
/// persona or tombstone change has no subject to record.
pub(super) fn unowned_bank([bank, owner, kind]: [Option<String>; 3]) -> Option<String> {
    let ownerless = ["persona", "tombstone_meta"].contains(&kind.as_deref()?);
    bank.filter(|_| !ownerless && known_owner(owner.as_deref()).is_none())
}

#[cfg(test)]
#[path = "restore_authority_slots_tests.rs"]
mod restore_authority_slots_tests;
