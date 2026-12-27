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
use crate::erase_hash::sha256_hex;
use crate::erase_sync_copies::KIND_ASSOC;
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow};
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
}

impl CopyOwner {
    /// The column encoding.
    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("two string lists always serialize")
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
    /// unless a dead letter shows content that [`crate::owner_unknown`] cannot place.
    #[must_use]
    pub fn is_link_without_subject(&self, kind: Option<&str>) -> bool {
        kind == Some(KIND_ASSOC) && self.subjects.is_empty()
    }

    /// This owner with the mark of `text`, the `belief:<proposition>` name the
    /// payload holds. The erasure of that name then finds the copy, and the owner
    /// does not hold the proposition.
    #[must_use]
    pub fn with_text_name(mut self, text: &str) -> Self {
        self.subjects.extend(text_name_mark(text));
        self.subjects.sort_unstable();
        self.subjects.dedup();
        self
    }
}

/// The mark of a `belief:` subject, or `None` for another subject.
pub(crate) fn text_name_mark(subject: &str) -> Option<String> {
    subject
        .starts_with(PREFIX)
        .then(|| format!("belief-text:{}", sha256_hex(b"copy owner", subject)))
}

/// Which stored copies a pass over them reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopySet {
    /// The copies that hold content and record no owner.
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

    /// The statement head that records an owner, and the condition under which
    /// a copy still needs one: it holds content and names no owner.
    pub(crate) const fn unowned(self) -> (&'static str, &'static str) {
        match self {
            Self::Journal => (
                "UPDATE sync_mutations SET copy_owner = ",
                r#"copy_owner IS NULL AND content_sealed <> '{"erased":true}'
                   AND entity_kind NOT IN ('persona', 'tombstone_meta')"#,
            ),
            Self::DeadLetter => (
                "UPDATE sync_dead_letter SET copy_owner = ",
                r#"copy_owner IS NULL
                   AND envelope_json NOT IN ('{"erased":true}', '{"refused":true}')"#,
            ),
        }
    }

    /// The condition that selects the copies of `set` in this table.
    pub(crate) const fn holds(self, set: CopySet) -> &'static str {
        match set {
            CopySet::NoOwner => self.unowned().1,
            CopySet::BeliefSubject => BELIEF_OWNER,
        }
    }

    /// The statement that settles one copy of [`CopySet::BeliefSubject`]: it
    /// blanks the copy `$1`, `$2` (bank, mutation id), or, with `owned`, records
    /// the owner `$1` on the copy `$2`, `$3`. SQLite numbers a parameter by its
    /// first use, so they are in that order.
    pub(crate) fn settle(self, owned: bool) -> String {
        if owned {
            let set_owner = self.unowned().0;
            format!(
                "{set_owner} $1 WHERE bank_id = $2 AND sync_mutation_id = $3 AND {BELIEF_OWNER}"
            )
        } else {
            let blank = self.blank();
            format!("{blank} WHERE bank_id = $1 AND sync_mutation_id = $2 AND {BELIEF_OWNER}")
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

/// The persona journal rows of a bank that still hold a payload. A row a client
/// recorded without content is not one.
pub(crate) const PERSONA_JOURNAL: &str = r#"entity_kind = 'persona'
    AND (content_sealed <> '{"erased":true}' OR encrypted <> 0)"#;

/// Blank one dead letter; the caller appends the `WHERE`. A refusal's detail
/// can quote the payload, so it is replaced with the payload.
pub(crate) const BLANK_DEAD_LETTER: &str = r#"UPDATE sync_dead_letter
    SET envelope_json = '{"erased":true}', copy_owner = NULL,
      detail = 'content erased', last_error = NULL "#;

/// The text of a reopened dead letter, for its `SET` list. A row without content
/// keeps its own text, so it stays without content; only its reason code follows
/// the later refusal.
pub(crate) const REOPENED_TEXT: &str = r#"detail = CASE
      WHEN sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}')
      THEN sync_dead_letter.detail ELSE excluded.detail END,
    last_error = CASE
      WHEN sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}')
      THEN NULL ELSE excluded.last_error END"#;

/// What a reopened dead letter records as its owner. It follows the envelope: a
/// content-free row has none, and a row that keeps its first envelope keeps the
/// first owner recorded for it.
pub(crate) const REOPENED_OWNER: &str = r#"CASE
    WHEN excluded.envelope_json = '{"erased":true}'
      OR sync_dead_letter.envelope_json IN ('{"erased":true}', '{"refused":true}') THEN NULL
    ELSE COALESCE(sync_dead_letter.copy_owner, excluded.copy_owner) END"#;

/// One copy and the owner found for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedCopy {
    /// The bank the row sits in.
    pub bank_id: String,
    /// The row's mutation id.
    pub sync_mutation_id: String,
    /// The owner found.
    pub owner: CopyOwner,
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

    /// Record the owner of each copy that still holds content and names none,
    /// in one transaction. A copy whose subject is already erased is blanked
    /// instead: that erasure could not tell whose copy it was.
    ///
    /// # Errors
    /// Storage failures.
    fn record_copy_owners(&self, table: CopyTable, copies: &[OwnedCopy]) -> Result<(), AmError>;

    /// Whether the store records an erasure of any subject, in any bank.
    ///
    /// # Errors
    /// Storage failures.
    fn records_erasure(&self) -> Result<bool, AmError>;

    /// Blank one copy while it still holds content and names no owner.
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
    /// when it is `None`. A copy that left the set meanwhile stays as it is.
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
