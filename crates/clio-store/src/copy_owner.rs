// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for who owns a stored sync copy: the owner a
//! sync journal row or a dead letter records beside a payload the erasure may
//! not be able to read, and the store operations that resolve and record it.
//!
//! ## Owns
//! - [`CopyOwner`] and its column encoding (`copy_owner` on `sync_mutations`
//!   and `sync_dead_letter`)
//! - [`CopyOwnerStore`], the lookups, the recording of an owner, and the
//!   blanking of a copy that can get none
//! - The statements that blank one stored copy, shared by every purge
//! - The mark an owner carries while the text name of its belief is erased
//!
//! ## Does not own
//! - Which copies an erasure blanks (`erase_sync_copies`)
//! - Reading an owner out of a payload (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to what a stored copy records about its owner, or to what a blanked
//! copy keeps, should normally require changes here. Changes to the erasure's
//! matching rules should not.
//!
//! Keep this module focused on the owner of a stored sync copy.

use crate::belief_subject::PREFIX;
use crate::dek::DekProvider;
use crate::erase_sync_copies::KIND_ASSOC;
use crate::keyed_digest::keyed_digest_hex;
use crate::sync_store::{JournalAppendOutcome, SyncDeadLetterRow, SyncJournalRow};
use clio_types::AmError;
use serde::{Deserialize, Serialize};

/// The data subjects and the local items one stored sync copy belongs to. Both
/// lists empty means the copy is known to belong to no one. A row with no
/// recorded owner is a different case: its owner is unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyOwner {
    /// The data subjects whose erasure blanks the copy, in any bank.
    pub subjects: Vec<String>,
    /// The items of the copy's own bank whose erasure blanks the copy.
    pub items: Vec<String>,
    /// The `belief:<proposition>` name the payload holds, when it holds one. The
    /// erasure of that name takes the copy too. The column stores only the mark of
    /// it, so an owner read back from the store has none.
    #[serde(skip)]
    pub text_name: Option<String>,
    /// Whether the payload can name more items than the owner does. The next pass that
    /// opens the copy adds them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

impl CopyOwner {
    /// The column encoding, with the text name as its mark. A write creates the key
    /// of the mark, as the write of a belief does.
    ///
    /// # Errors
    /// The blind-index key cannot be resolved or created.
    pub(crate) fn encode(&self, kms: &dyn DekProvider) -> Result<String, AmError> {
        let mut stored = self.clone();
        if let Some(text) = &self.text_name {
            stored
                .subjects
                .push(mark(&*kms.ensure_blind_index_key()?, text));
            stored.subjects.sort_unstable();
            stored.subjects.dedup();
        }
        Ok(serde_json::to_string(&stored).expect("string lists and a flag always serialize"))
    }

    /// The names of the subjects whose erasure blanks the copy.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.subjects
            .iter()
            .chain(&self.text_name)
            .map(String::as_str)
    }

    /// Parse the column encoding. A value that does not parse is an unknown
    /// owner, the case the erasure treats most strictly.
    #[must_use]
    pub fn decode(column: Option<&str>) -> Option<Self> {
        column.and_then(|raw| serde_json::from_str(raw).ok())
    }

    /// Whether a copy records an owner that does not parse. No later pass
    /// records another one for it, so an erasure takes it as a copy of anyone.
    pub(crate) fn unreadable(column: Option<&str>) -> bool {
        column.is_some() && Self::decode(column).is_none()
    }

    /// Whether the copy of a `kind` change still has no known owner with this one
    /// recorded, for an erasure and for a restore alike: a graph link names items,
    /// and an item not stored here gives no subject. Another kind that names items
    /// alone, such as the close of an item never stored here, has a known owner,
    /// unless a dead letter holds content that [`crate::owner_unknown`] cannot place.
    #[must_use]
    pub fn is_link_without_subject(&self, kind: Option<&str>) -> bool {
        kind == Some(KIND_ASSOC) && self.subjects.is_empty()
    }
}

/// The column value of a row that records `owner`.
///
/// # Errors
/// As [`CopyOwner::encode`].
pub(crate) fn encoded(
    owner: Option<&CopyOwner>,
    kms: &dyn DekProvider,
) -> Result<Option<String>, AmError> {
    owner.map(|owner| owner.encode(kms)).transpose()
}

/// Domain label, so this digest never equals another role's under the same key.
const MARK_DOMAIN: &[u8] = b"clio/copy-owner/text-name/v1";

/// The mark of a `belief:<proposition>` name: a digest under the blind-index key, as
/// the identity key of a belief is, so the column does not tell the proposition.
fn mark(key: &[u8; 32], text: &str) -> String {
    format!(
        "belief-text:{}",
        keyed_digest_hex(key, MARK_DOMAIN, text.as_bytes(), 32)
    )
}

/// Whether a stored copy carries a mark.
pub(crate) const HOLDS_MARK: &str = r#"SELECT
    EXISTS (SELECT 1 FROM sync_mutations WHERE copy_owner LIKE '%"belief-text:%')
    OR EXISTS (SELECT 1 FROM sync_dead_letter WHERE copy_owner LIKE '%"belief-text:%')"#;

/// The mark to find the copies of `subject` by, or `None` when no copy can carry it.
///
/// A lookup never creates key material. Without the key no copy can carry a mark,
/// unless the key store is wrong: `holds_mark` ([`HOLDS_MARK`]) tells the two apart,
/// so an erasure with such a key store fails instead of passing copies over.
///
/// # Errors
/// The key cannot be resolved while a copy carries a mark, or `holds_mark` fails.
pub(crate) fn lookup_mark(
    kms: &dyn DekProvider,
    subject: &str,
    holds_mark: impl FnOnce() -> Result<bool, AmError>,
) -> Result<Option<String>, AmError> {
    if !subject.starts_with(PREFIX) {
        return Ok(None);
    }
    let key = match kms.blind_index_key() {
        Ok(key) => key,
        Err(_) if !holds_mark()? => return Ok(None),
        Err(_) => kms.blind_index_key()?,
    };
    Ok(Some(mark(&key, subject)))
}

/// Which stored copies a pass over them reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopySet {
    /// The copies that hold content and record no owner, or only a part of it.
    NoOwner,
    /// The copies whose recorded owner is a `belief:` subject. The payload can
    /// hold another name of that subject than the owner does.
    BeliefSubject,
}

/// The condition of [`CopySet::BeliefSubject`]. A blanked copy has no owner.
const BELIEF_OWNER: &str = r#"copy_owner LIKE '%"belief:%'"#;

/// Which table a stored copy sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyTable {
    /// `sync_mutations`.
    Journal,
    /// `sync_dead_letter`.
    DeadLetter,
}

impl CopyTable {
    /// The statement head that blanks one copy of this table.
    pub(crate) const fn blank(self) -> &'static str {
        match self {
            Self::Journal => BLANK_JOURNAL,
            Self::DeadLetter => BLANK_DEAD_LETTER,
        }
    }

    /// The statement head that records an owner on a copy of this table.
    pub(crate) const fn set_owner(self) -> &'static str {
        match self {
            Self::Journal => "UPDATE sync_mutations SET copy_owner = ",
            Self::DeadLetter => "UPDATE sync_dead_letter SET copy_owner = ",
        }
    }

    /// The condition under which a copy still needs an owner: it holds content and
    /// names none, or only a part of it.
    const fn unowned(self) -> &'static str {
        match self {
            Self::Journal => {
                r#"(copy_owner IS NULL OR copy_owner LIKE '%"partial":true%')
                   AND content_sealed <> '{"erased":true}' AND entity_kind <> 'tombstone_meta'"#
            }
            Self::DeadLetter => {
                r#"(copy_owner IS NULL OR copy_owner LIKE '%"partial":true%')
                   AND envelope_json NOT IN ('{"erased":true}', '{"refused":true}')"#
            }
        }
    }

    /// The condition that selects the copies of `set` in this table.
    pub(crate) const fn holds(self, set: CopySet) -> &'static str {
        match set {
            CopySet::NoOwner => self.unowned(),
            CopySet::BeliefSubject => BELIEF_OWNER,
        }
    }
}

/// Blank one journal row; the caller appends the `WHERE`. The payload becomes
/// [`crate::ERASED_SYNC_PAYLOAD`], which a pull skips, and the owner goes with
/// it. The id of an edge, persona, task, or failure can hold text the caller
/// chose, so it goes too. A redelivery is matched by the mutation id, which
/// stays. The content-hash guard no longer finds the row, so the same content
/// under a new mutation id reaches the apply path, which refuses it.
pub(crate) const BLANK_JOURNAL: &str = r#"UPDATE sync_mutations
    SET content_sealed = '{"erased":true}', encrypted = 0, copy_owner = NULL,
      entity_id = CASE WHEN entity_kind IN ('assoc_edge', 'persona', 'task', 'failure')
        THEN '' ELSE entity_id END "#;

/// Whether the store records an erasure of any subject, in any bank: a
/// tombstone, or a key row marked shredded, which an erasure commits with its
/// purge and before its tombstones.
pub(crate) const RECORDS_ERASURE: &str = "SELECT
    EXISTS (SELECT 1 FROM compliance_tombstones)
    OR EXISTS (SELECT 1 FROM subject_keys WHERE shredded_at IS NOT NULL)
    OR EXISTS (SELECT 1 FROM subject_bank_keys WHERE shredded_at IS NOT NULL)";

/// The one journal row a reader found, for [`BLANK_JOURNAL`], while it still holds
/// the content the reader saw.
pub(crate) const READ_ROW: &str =
    "WHERE bank_id = $1 AND sync_mutation_id = $2 AND content_sealed = $3";

/// The persona journal rows of a bank whose key an erasure removes although they hold no
/// payload. They are no persona content, so they do not count as purged.
pub(crate) const EMPTY_PERSONA_JOURNAL: &str = "entity_kind = 'persona' AND content_sealed IS NULL";

/// The persona journal rows of a bank that still hold a payload.
pub(crate) const PERSONA_JOURNAL: &str = r#"entity_kind = 'persona'
    AND (content_sealed <> '{"erased":true}' OR encrypted <> 0)"#;

/// Blank one dead letter; the caller appends the `WHERE`. A refusal's detail
/// can quote the payload, so it is replaced with the payload.
pub(crate) const BLANK_DEAD_LETTER: &str = r#"UPDATE sync_dead_letter
    SET envelope_json = '{"erased":true}', copy_owner = NULL,
      detail = 'content erased', last_error = NULL "#;

/// The text of a reopened dead letter, for its `SET` list. A row without content
/// keeps its own text, so it stays without content. So does a row that keeps its
/// first envelope when the later delivery had another one, because the text can
/// quote that delivery. Only the reason code follows the later refusal then.
pub(crate) const REOPENED_TEXT: &str = r#"detail = CASE
      WHEN sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}')
        OR excluded.envelope_json NOT IN ('{"erased":true}', sync_dead_letter.envelope_json)
      THEN sync_dead_letter.detail ELSE excluded.detail END,
    last_error = CASE
      WHEN sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}') THEN NULL
      WHEN excluded.envelope_json NOT IN ('{"erased":true}', sync_dead_letter.envelope_json)
      THEN sync_dead_letter.last_error ELSE excluded.last_error END"#;

/// What a reopened dead letter records as its owner. It follows the envelope: a
/// content-free row has none, and a row that keeps its first envelope keeps the
/// first owner recorded for it. A later delivery gives an owner to a row without one
/// only when it has the envelope the row stores; the owner of another envelope says
/// nothing about the stored one.
pub(crate) const REOPENED_OWNER: &str = r#"CASE
    WHEN excluded.envelope_json = '{"erased":true}'
      OR sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}') THEN NULL
    WHEN sync_dead_letter.copy_owner IS NULL
      AND sync_dead_letter.envelope_json = excluded.envelope_json THEN excluded.copy_owner
    ELSE sync_dead_letter.copy_owner END"#;

/// One copy and the owner found for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedCopy {
    /// The bank the row sits in.
    pub bank_id: String,
    /// The row's mutation id.
    pub sync_mutation_id: String,
    /// The owner found.
    pub owner: CopyOwner,
    /// Whether the opened change holds content of a subject it does not name, as
    /// [`CopyOwnerStore::dead_letter_open_unnamed`] takes it.
    pub unnamed: bool,
}

impl OwnedCopy {
    /// The copy `sync_mutation_id` of `bank_id`, which belongs to `owner`.
    #[must_use]
    pub fn new(bank_id: &str, sync_mutation_id: &str, owner: CopyOwner) -> Self {
        Self {
            bank_id: bank_id.to_owned(),
            sync_mutation_id: sync_mutation_id.to_owned(),
            owner,
            unnamed: false,
        }
    }
}

/// Resolving and recording the owner of a stored sync copy.
pub trait CopyOwnerStore {
    /// The carrier items of the bank's triples, open or ended, that match the
    /// subject, the predicate, and the object when one is given.
    ///
    /// # Errors
    /// Storage failures, or a key store that cannot be read.
    fn triple_carriers(
        &self,
        bank_id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
    ) -> Result<Vec<String>, AmError>;

    /// The data subjects of these items of the bank, without duplicates. An
    /// item that is absent or has no subject adds none.
    ///
    /// # Errors
    /// Storage failures.
    fn item_subjects(&self, bank_id: &str, item_ids: &[String]) -> Result<Vec<String>, AmError>;

    /// The journal rows of `set`, after the
    /// `(bank_id, sync_mutation_id)` position, in that order. Rows sealed under
    /// a sync key are left out unless `client_sealed` is set, so a node without
    /// one does not read a whole journal it cannot open.
    ///
    /// # Errors
    /// Storage failures.
    fn journal_copies(
        &self,
        set: CopySet,
        after: (&str, &str),
        limit: usize,
        client_sealed: bool,
    ) -> Result<Vec<SyncJournalRow>, AmError>;

    /// The dead-letter twin of [`Self::journal_copies`].
    ///
    /// # Errors
    /// Storage failures.
    fn dead_letter_copies(
        &self,
        set: CopySet,
        after: (&str, &str),
        limit: usize,
    ) -> Result<Vec<SyncDeadLetterRow>, AmError>;

    /// Record the owner of each copy that still holds content and names none, or
    /// only a part of it, in one transaction. A copy whose subject is already erased is blanked
    /// instead: that erasure could not tell whose copy it was. So is a dead letter
    /// that names no subject, in a store that records any erasure.
    ///
    /// # Errors
    /// Storage failures.
    fn record_copy_owners(&self, table: CopyTable, copies: &[OwnedCopy]) -> Result<(), AmError>;

    /// [`SyncStore::journal_append`](crate::SyncStore::journal_append) for a change the
    /// caller opened that holds content of a subject no one can name. The transaction
    /// that writes the row blanks it in a store that records any erasure.
    ///
    /// # Errors
    /// Storage failures.
    fn journal_append_unnamed(&self, row: &SyncJournalRow)
    -> Result<JournalAppendOutcome, AmError>;

    /// The dead-letter twin of [`Self::journal_append_unnamed`]. A row that records an
    /// owner already keeps its content when this one has none.
    ///
    /// # Errors
    /// Storage failures.
    fn dead_letter_open_unnamed(&self, row: &SyncDeadLetterRow) -> Result<(), AmError>;

    /// Whether the store records an erasure of any subject, in any bank.
    ///
    /// # Errors
    /// Storage failures.
    fn records_erasure(&self) -> Result<bool, AmError>;

    /// Blank one copy of [`CopySet::NoOwner`] while it still is in that set.
    ///
    /// # Errors
    /// Storage failures.
    fn blank_unowned_copy(
        &self,
        table: CopyTable,
        bank_id: &str,
        sync_mutation_id: &str,
    ) -> Result<(), AmError>;

    /// Record `owner` on one copy of [`CopySet::BeliefSubject`], or blank the copy
    /// when it is `None` or the store records an erasure of it. A copy that left the
    /// set meanwhile stays as it is.
    ///
    /// # Errors
    /// Storage failures.
    fn settle_belief_copy(
        &self,
        table: CopyTable,
        bank_id: &str,
        sync_mutation_id: &str,
        owner: Option<&CopyOwner>,
    ) -> Result<(), AmError>;

    /// Blank a journal row that no longer opens because its key is destroyed,
    /// while the row still holds the content `row` was read with. An erasure
    /// blanks such a row itself, except one sealed before it and stored after it.
    ///
    /// # Errors
    /// Storage failures.
    fn blank_erased_row(&self, row: &SyncJournalRow) -> Result<(), AmError>;
}

#[cfg(test)]
#[path = "copy_owner_tests.rs"]
mod copy_owner_tests;
