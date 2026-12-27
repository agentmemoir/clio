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
//! - `KeySlots::facts`, `KeySlots::slot_facts`, `KeySlots::sealed_facts`, and
//!   `KeySlots::plain_content_facts`
//! - The `subject_bank_keys` rows the archive may trust: only a row whose slot
//!   is its subject's shared slot, or a name that holds its bank and subject
//!   under any tag, ties that slot to the pair
//!
//! ## Does not own
//! - The columns that hold sealed content (`clio_store::subject_sealed_columns`)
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
    CiphertextEnvelope, CopyOwner, ERASED_SYNC_PAYLOAD, OWNERLESS_KINDS, REFUSED_SYNC_PAYLOAD,
    dead_letter_subjects, owner_unknown, sha256_hex,
};
use clio_types::subject_bank_slot_pair;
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
    /// The subjects a usable slot can hold the key of, or `None` when the
    /// archive carries no key member.
    readable: Option<BTreeSet<String>>,
    /// The bank-slot tag of the archive's key store.
    tag: Option<String>,
    /// The slot of its own that a bank has for a subject hash.
    own: BTreeMap<(String, String), String>,
    /// How many `subject_bank_keys` rows of an archive with a key member name
    /// a slot no write of the archive's own format records: the archive
    /// proves nothing about them and refuses.
    untrusted: usize,
}

impl KeySlots {
    /// The slots of an archive whose usable slots are named `live` and whose
    /// `subject_bank_keys` rows are `rows`: bank id, subject id, slot. `tag` is
    /// the bank-slot tag of the archive's key store.
    ///
    /// A row may name the subject's shared slot, or a slot whose name holds its
    /// bank and subject under any tag: those are the names a write records,
    /// through this key store or another one of the database. Every other row
    /// names a slot of someone else, or of no one, so it is refused through [`Self::untrusted_facts`] instead of
    /// tying the slot to the pair: a changed archive could otherwise make a
    /// live key of one subject count as the key of another, or point a bank's
    /// items at a slot that is not live. An archive with no key member carries
    /// no tag and no usable key, so its rows are read as before: the facts
    /// they yield name the bank and subject whatever slot they name.
    pub(super) fn new(
        salt: &[u8],
        live: Option<&BTreeSet<String>>,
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
        let hashes = |name: &String| {
            let owners = slot_owners(salt, tag, name);
            owners.into_iter().map(|(_, subject_hash)| subject_hash)
        };
        Self {
            live: live.map(|names| names.iter().map(|name| sha256_hex(salt, name)).collect()),
            readable: live.map(|names| names.iter().flat_map(hashes).collect()),
            tag: tag.map(str::to_owned),
            own,
            untrusted,
        }
    }

    /// One [`MemberFacts::Unknown`] per `subject_bank_keys` row that names no
    /// slot of its bank and subject.
    pub(super) fn untrusted_facts(&self) -> Vec<MemberFacts> {
        vec![MemberFacts::Unknown; self.untrusted]
    }

    /// One fact per owner the name of a slot of the key store gives
    /// ([`slot_owners`]), each a live key while the slot holds a usable key.
    pub(super) fn slot_facts(
        &self,
        salt: &[u8],
        tag: Option<&str>,
        name: &str,
    ) -> Vec<MemberFacts> {
        let slot = sha256_hex(salt, name);
        let owners = slot_owners(salt, tag, name).into_iter();
        owners
            .flat_map(|owner| denial_scopes(&slot, owner))
            .map(|reference| self.fact(&slot, reference))
            .collect()
    }

    /// The fact of `reference`, whose content depends on `slot`.
    fn fact(&self, slot: &str, (bank, subject_hash): Reference) -> MemberFacts {
        match self.live.as_ref().map(|live| live.contains(slot)) {
            None => MemberFacts::UnprovenKey { subject_hash, bank },
            Some(true) => MemberFacts::LiveKey { subject_hash, bank },
            Some(false) => MemberFacts::Reference { subject_hash },
        }
    }

    /// The slot `reference` depends on: the slot of its own the bank has, else
    /// the shared slot.
    fn slot<'a>(&'a self, (bank, subject_hash): &'a Reference) -> &'a str {
        bank.as_ref()
            .and_then(|bank| self.own.get(&(bank.clone(), subject_hash.clone())))
            .unwrap_or(subject_hash)
    }

    /// The [`denial_scopes`] of every reference, under the slot it depends on.
    fn scoped(&self, references: BTreeSet<Reference>) -> BTreeSet<Reference> {
        let scopes = |reference: Reference| {
            let slot = self.slot(&reference).to_owned();
            denial_scopes(&slot, reference)
        };
        references.into_iter().flat_map(scopes).collect()
    }

    /// One fact per reference, or [`MemberFacts::None`] when there is none. A
    /// reference is a live key when the slot it depends on holds a usable key,
    /// and an unproven key when the archive carries no key member. Every other
    /// one is the content-free [`MemberFacts::Reference`].
    pub(super) fn facts(&self, references: BTreeSet<Reference>) -> Vec<MemberFacts> {
        if references.is_empty() {
            return vec![MemberFacts::None];
        }
        self.scoped(references)
            .into_iter()
            .map(|reference| self.fact(self.slot(&reference), reference.clone()))
            .collect()
    }

    /// The facts of sealed content, read from the slot its own envelope names. A
    /// `subject_bank_keys` row gives the slot of a write made now, and content
    /// sealed before that row can still depend on another one.
    ///
    /// `rows` are the bank id, the subject id, and the slot of each sealed value. A
    /// table without a subject column gives no subject, and then the slot names it
    /// ([`slot_owners`]): a slot of a bank and subject counts for that pair.
    /// A slot without a usable key adds nothing, because its content is unreadable.
    pub(super) fn sealed_facts(&self, salt: &[u8], rows: Rows<3>) -> Vec<MemberFacts> {
        rows.into_iter()
            .filter_map(|[bank, subject, slot]| Some((bank, subject, slot?)))
            .flat_map(|(bank, subject, slot)| {
                let owners = match subject {
                    Some(subject) => vec![(None, sha256_hex(salt, &subject))],
                    None => slot_owners(salt, self.tag.as_deref(), &slot),
                };
                let slot = sha256_hex(salt, &slot);
                let of_bank = |(of, hash): Reference| (of.or_else(|| bank.clone()), hash);
                let scopes = owners
                    .into_iter()
                    .flat_map(|owner| denial_scopes(&slot, of_bank(owner)));
                scopes
                    .map(|reference| self.fact(&slot, reference))
                    .collect::<Vec<_>>()
            })
            .filter(|fact| !matches!(fact, MemberFacts::Reference { .. }))
            .collect()
    }

    /// One [`MemberFacts::PlainContent`] per distinct bank and subject that own
    /// a stored sync copy, by the rules the erasure blanks with: the plaintext
    /// content of a dead-letter envelope ([`dead_letter_subjects`]) and the
    /// owner a row records ([`CopyOwner`]). An owner can hold the mark of the text name
    /// of a belief, and the erasure of that name denies the mark as well.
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
            let change = serde_json::from_str::<serde_json::Value>(&envelope).unwrap_or_default();
            let text = |key: &str| change.get(key).and_then(serde_json::Value::as_str);
            let written_for = text("bank").map(str::to_owned);
            let owned = CopyOwner::decode(owner.as_deref())
                .filter(|owner| !owner_unknown(Some(owner), &envelope));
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
        self.scoped(references)
            .into_iter()
            .map(|(bank, subject_hash)| MemberFacts::PlainContent { subject_hash, bank })
            .chain(self.unowned_facts(unowned))
            .collect()
    }

    /// One [`MemberFacts::UnownedCopy`] per bank that keeps a sync copy with
    /// content and no known owner.
    pub(super) fn unowned_facts(&self, banks: BTreeSet<String>) -> Vec<MemberFacts> {
        banks
            .into_iter()
            .map(|bank| MemberFacts::UnownedCopy {
                bank,
                subjects: self.readable.clone(),
            })
            .collect()
    }
}

/// Every reference a denial can reach content of `reference` by, when the content
/// depends on `slot`: the reference, and the shared slot of its subject when that is
/// the slot. A denial of the shared slot lists the banks it covered, and the bank of
/// the content can be another one. Every fact with a subject is made from this.
fn denial_scopes(slot: &str, reference: Reference) -> impl Iterator<Item = Reference> + use<> {
    let shared = (slot == reference.1).then(|| (None, reference.1.clone()));
    BTreeSet::from_iter(std::iter::once(reference).chain(shared)).into_iter()
}

/// Everyone whose key the slot `name` of a key store can hold: the subject whose
/// id is the name, and, for the name of a slot of a bank and subject, that pair.
///
/// The name alone decides, not the table, a row, or the tag `tag` the key store
/// records, because an archive can lack each of them. A store that release 0.3.2
/// wrote can hold a subject whose id has the shape of such a name, and nothing
/// in the archive proves which of the two it is, so both are checked against the
/// denials.
fn slot_owners(salt: &[u8], tag: Option<&str>, name: &str) -> Vec<Reference> {
    let pair = subject_bank_slot_pair(tag, name)
        .map(|(bank, subject)| (Some(bank.to_owned()), sha256_hex(salt, subject)));
    std::iter::once((None, sha256_hex(salt, name)))
        .chain(pair)
        .collect()
}

/// Whether a `subject_bank_keys` row may name `slot` for its bank and subject:
/// the subject's shared slot, or a name that holds the pair. The tag in the name
/// does not decide, because a database reached through two key stores, or through
/// a replaced one, keeps rows with the tag of the store that made them. `tag` is
/// the tag of the archive's key store, as in [`slot_owners`].
fn names_own_slot(tag: Option<&str>, bank: &str, subject: &str, slot: &str) -> bool {
    slot == subject || subject_bank_slot_pair(tag, slot) == Some((bank, subject))
}

/// The key slot a stored value names, or `None` for one that is no envelope of
/// this server.
pub(super) fn sealed_slot(value: &str) -> Option<String> {
    let envelope = CiphertextEnvelope::from_storage_string(value).ok()?;
    Some(envelope.subject_id)
}

/// Whether a stored sync payload is more than the marker of a blanked one.
pub(super) fn holds_content(payload: &str) -> bool {
    !["", ERASED_SYNC_PAYLOAD, REFUSED_SYNC_PAYLOAD].contains(&payload)
}

/// The owner the row of one `kind` change records, or `None` when it does not tell
/// whose the copy is: it records none, or the change is a graph link with no known
/// subject ([`CopyOwner::is_link_without_subject`]).
fn known_owner(column: Option<&str>, kind: Option<&str>) -> Option<CopyOwner> {
    CopyOwner::decode(column).filter(|owner| !owner.is_link_without_subject(kind))
}

/// The bank of one journal row that holds content, when [`known_owner`] gives no
/// owner. The columns are the bank id, the owner, and the kind of the change; a
/// persona or tombstone change has no subject to record.
pub(super) fn unowned_bank([bank, owner, kind]: [Option<String>; 3]) -> Option<String> {
    let kind = kind?;
    let ownerless = OWNERLESS_KINDS.contains(&kind.as_str());
    bank.filter(|_| !ownerless && known_owner(owner.as_deref(), Some(&kind)).is_none())
}

#[cfg(test)]
#[path = "restore_authority_slots_tests.rs"]
mod restore_authority_slots_tests;

#[cfg(test)]
#[path = "restore_authority_slots_sealed_tests.rs"]
mod restore_authority_slots_sealed_tests;

#[cfg(test)]
#[path = "restore_authority_slots_refusal_tests.rs"]
mod restore_authority_slots_refusal_tests;
