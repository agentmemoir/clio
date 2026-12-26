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
//! - The `subject_bank_keys` rows the archive may trust: only a row whose slot
//!   is its subject's shared slot, or the name the archive's tag makes for the
//!   pair, ties that slot to the pair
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
use clio_types::subject_bank_key_slot;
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
    /// How many `subject_bank_keys` rows of an archive with a key member name
    /// a slot no write of the archive's own format records: the archive
    /// proves nothing about them and refuses.
    untrusted: usize,
}

impl KeySlots {
    /// The slots of an archive whose usable slots are `live` and whose
    /// `subject_bank_keys` rows are `rows`: bank id, subject id, slot. `tag` is
    /// the bank-slot tag of the archive's key store.
    ///
    /// A row may name the subject's shared slot, or the name its key store's
    /// tag makes for the bank and subject: those are the names a write
    /// records. Every other row names a slot whose owner the archive cannot
    /// prove, so it is refused through [`Self::untrusted_facts`] instead of
    /// tying the slot to the pair: a changed archive could otherwise make a
    /// live key of one subject count as the key of another, or point a bank's
    /// items at a slot that is not live. An archive with no key member carries
    /// no tag and no usable key, so its rows are read as before: the facts
    /// they yield name the bank and subject whatever slot they name.
    pub(super) fn new(
        salt: &[u8],
        live: Option<BTreeSet<String>>,
        tag: Option<&str>,
        rows: Rows<3>,
    ) -> Self {
        let mut own = BTreeMap::new();
        let mut untrusted = 0;
        for [bank, subject, slot] in rows {
            let (Some(bank), Some(subject), Some(slot)) = (bank, subject, slot) else {
                continue;
            };
            if live.is_some() && !names_own_slot(tag, &bank, &subject, &slot) {
                untrusted += 1;
            } else if subject != slot {
                own.insert((bank, sha256_hex(salt, &subject)), sha256_hex(salt, &slot));
            }
        }
        Self {
            live,
            own,
            untrusted,
        }
    }

    /// One [`MemberFacts::Unknown`] per `subject_bank_keys` row that names no
    /// slot of its bank and subject.
    pub(super) fn untrusted_facts(&self) -> Vec<MemberFacts> {
        vec![MemberFacts::Unknown; self.untrusted]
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
            let owned = CopyOwner::decode(owner.as_deref());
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
    /// content and no recorded owner.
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

/// Whether a `subject_bank_keys` row may name `slot` for its bank and subject:
/// the subject's shared slot, or the name the key store whose tag is `tag`
/// makes for the pair. Those are the names a write records, so every other
/// name is one the archive's own format never wrote.
fn names_own_slot(tag: Option<&str>, bank: &str, subject: &str, slot: &str) -> bool {
    slot == subject || tag.is_some_and(|tag| slot == subject_bank_key_slot(tag, bank, subject))
}

/// Whether a stored sync payload is more than the marker of a blanked one.
pub(super) fn holds_content(payload: &str) -> bool {
    !["", ERASED_SYNC_PAYLOAD, REFUSED_SYNC_PAYLOAD].contains(&payload)
}

/// The bank of one journal row that holds content, when the row records no
/// owner. The columns are the bank id, the owner, and the kind of the change; a
/// persona or tombstone change has no subject to record.
pub(super) fn unowned_bank([bank, owner, kind]: [Option<String>; 3]) -> Option<String> {
    let ownerless = ["persona", "tombstone_meta"].contains(&kind.as_deref()?);
    bank.filter(|_| !ownerless && CopyOwner::decode(owner.as_deref()).is_none())
}

#[cfg(test)]
#[path = "restore_authority_slots_tests.rs"]
mod restore_authority_slots_tests;

#[cfg(test)]
#[path = "restore_authority_slots_refusal_tests.rs"]
mod restore_authority_slots_refusal_tests;
