// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the compliance-erasure persistence contract:
//! crypto-shredding a data subject's DEK, purging derived structures, and
//! writing content-free tombstones.
//!
//! ## Owns
//! - `ComplianceStore` trait and its request/outcome types
//! - `BankScopeStore` trait (the live erasure bank set) and its test module
//! - The atomic purge + tombstone transaction contract (backend SQL per driver)
//! - Shared erasure input validation and the per-item purge record type
//!
//! ## Does not own
//! - Erasure authorization, confirmation gating, or telemetry (see `clio-compliance`)
//! - KMS key material internals (see [`crate::dek`])
//! - Derived-structure recomputation scheduling (`clio-write` memory)
//!
//! ## Boundary
//!
//! Changes to which rows the erasure transaction purges should normally require
//! changes here and in the per-backend `*_erase` modules. Changes to the
//! compliance workflow should not require changes here.
//!
//! Keep this module focused on the erasure persistence contract.

use crate::erasure_plan::{DeniedSlot, ErasurePlan};
use crate::model::ItemIdentity;
use clio_types::{AmError, ErrorCode};

/// One erased item row (metadata only), shared by the backend drivers.
pub(crate) struct EraseRow {
    /// Item row id to purge derived structures for.
    pub(crate) item_id: String,
    /// Semantic category, copied into the tombstone.
    pub(crate) category: Option<String>,
}

/// The SPO triple rows one purge step deleted, shared by the backend drivers.
///
/// The ids travel with the count because the erasure still has to blank the
/// sync-journal and dead-letter copies of the same triple payloads, and those
/// rows are keyed by triple id rather than by item id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PurgedTriples {
    /// Triple rows deleted.
    pub(crate) rows: usize,
    /// Ids of the deleted triple rows.
    pub(crate) ids: Vec<String>,
}

/// What one bank's derived-row purge removed, shared by the backend drivers.
///
/// A named tally rather than a tuple, because the erasure transaction has to
/// fold several banks together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BankPurge {
    /// Dense vector rows deleted.
    pub(crate) vectors: usize,
    /// Association edges deleted.
    pub(crate) edges: usize,
    /// MemTree nodes deleted or re-marked dirty.
    pub(crate) memtree: usize,
    /// SPO triple rows deleted.
    pub(crate) triples: usize,
    /// Derived (hub-distilled) items purged because they referenced an erased
    /// item.
    pub(crate) derived_items: Vec<String>,
}

impl BankPurge {
    /// Fold another bank's tally into this one.
    pub(crate) fn absorb(&mut self, other: BankPurge) {
        self.vectors += other.vectors;
        self.edges += other.edges;
        self.memtree += other.memtree;
        self.triples += other.triples;
        self.derived_items.extend(other.derived_items);
    }
}

/// Validate the shared erasure-input contract before opening a transaction.
pub(crate) fn validate_spec(
    spec: &SubjectEraseSpec<'_>,
    kms: &dyn crate::DekProvider,
) -> Result<(), AmError> {
    if spec.bank_id.is_empty() {
        return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
    }
    // A reserved key slot is never a subject, so no erasure can destroy one.
    // An id an earlier build stored with the bank-slot prefix stays erasable:
    // a bank slot carries this key store's tag, which such an id cannot name.
    clio_types::validate_erasure_subject_id(spec.subject_id)?;
    crate::bank_slot::refuse_bank_slot(kms, spec.subject_id)?;
    if spec.request_id.trim().is_empty() || spec.legal_basis.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "request_id and legal_basis are required",
        ));
    }
    Ok(())
}

/// Inputs for one crypto-shred transaction.
#[derive(Debug, Clone)]
pub struct SubjectEraseSpec<'a> {
    /// Bank isolation key.
    pub bank_id: &'a str,
    /// Data-subject id whose DEK is destroyed.
    pub subject_id: &'a str,
    /// Caller compliance tracking id.
    pub request_id: &'a str,
    /// Legal basis (e.g. `GDPR_ART_17`).
    pub legal_basis: &'a str,
    /// Machine reason code (e.g. `COMPLIANCE_CRYPTO_SHRED`).
    pub reason_code: &'a str,
    /// Erasure timestamp (UTC text) recorded with the tombstone.
    pub deleted_at: &'a str,
    /// Deployment salt for the one-way tombstone hashes.
    pub salt: &'a [u8],
    /// The key slot the caller recorded a denial for. The erasure refuses when
    /// the bank uses another slot by then. `None` erases the slot it uses.
    pub slot: Option<DeniedSlot<'a>>,
    /// The banks the request was confirmed for. The erasure refuses when another
    /// bank holds the subject under the slot by then. `None` erases the slot for
    /// every bank on it.
    pub banks: Option<&'a [String]>,
}

/// Content-free tombstone row as read back for verification.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComplianceTombstoneView {
    /// Request id that authorized the erasure.
    pub request_id: String,
    /// Legal basis recorded for the erasure.
    pub legal_basis: String,
    /// One-way hash of the data-subject id.
    pub subject_hash: String,
    /// One-way hash of the erased item id (`None` for a subject-level row).
    pub item_id_hash: Option<String>,
    /// Semantic category, when the erased item was semantic.
    pub category: Option<String>,
    /// Deletion reason code.
    pub reason_code: String,
    /// Erasure timestamp.
    pub deleted_at: String,
}

/// Result of one crypto-shred transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectEraseOutcome {
    /// Plaintext item ids that were erased (never persisted in tombstones).
    pub item_ids: Vec<String>,
    /// Semantic categories seen among the erased items.
    pub categories: Vec<String>,
    /// One-way hashes, aligned with `item_ids`.
    pub item_hashes: Vec<String>,
    /// One-way hash of the data-subject id.
    pub subject_hash: String,
    /// Dense vector rows purged.
    pub vectors_purged: usize,
    /// Association edges purged.
    pub assoc_edges_purged: usize,
    /// Derived MemTree nodes purged or re-marked dirty.
    pub memtree_nodes_purged: usize,
    /// SPO triple rows deleted, together with the sync-journal and dead-letter
    /// payload copies of the same triples. Counted because a triple row keeps
    /// its plaintext `subject` + `predicate` identity key after the DEK is
    /// destroyed, so the erasure is only complete once the row is gone.
    pub triples_purged: usize,
    /// Derived (hub-distilled) items purged because they referenced an erased item.
    pub derived_items_purged: usize,
    /// Persona rows whose sealed `context_cipher` this attempt cleared
    /// (persona context is bank-scoped, so any verified erasure in its bank
    /// purges it). The count is the rows this attempt cleared, so rows an
    /// earlier attempt cleared are not counted again and a completion after a
    /// retry can report zero.
    pub persona_context_rows_purged: usize,
    /// Tombstone rows written.
    pub tombstones_written: usize,
}

/// Persistence contract for the compliance erasure path.
///
/// Implementations MUST commit the derived-row purge and the shredded marker of
/// the key slot before they destroy the DEK in it, so a crash between the two
/// leaves the subject closed for writes instead of a destroyed key with no
/// marker. They then insert the tombstone rows with no plaintext kept in the
/// ledger.
///
/// An erasure destroys the slot the requesting bank uses for the subject. A slot
/// of that bank alone is erased with the bank's rows and leaves every other bank
/// readable; the shared slot is erased with the rows of every bank that uses
/// it.
pub trait ComplianceStore: Send + Sync {
    /// Bank-scoped item identities belonging to a data subject (no content/DEK).
    ///
    /// # Errors
    /// Storage failures.
    fn list_subject_items(
        &self,
        bank_id: &str,
        subject_id: &str,
    ) -> Result<Vec<ItemIdentity>, AmError>;

    /// Purge derived rows, mark the subject's key slot shredded, destroy its DEK,
    /// and write tombstones.
    ///
    /// The purge and the marker commit before the DEK destruction, so a failure
    /// after that commit leaves the subject refused for later writes while the
    /// request stays retryable.
    ///
    /// Returns [`clio_types::ErrorCode::NotFound`] when the requesting bank has
    /// neither items, nor beliefs, nor sync copies of the subject, nor persona
    /// context rows, and the slot it uses has no key record, no key in the key
    /// store, and no sync copy sealed under it in any bank (no invalid
    /// tombstone is written), also when another bank holds the subject under a
    /// slot of its own. Persona context is bank-scoped, so
    /// a bank holding persona context rows is treated as holding erasable
    /// content and the erase proceeds with a context purge.
    ///
    /// The returned outcome counts the rows this attempt cleared, so rows an
    /// earlier attempt's purge already cleared are not counted again; a
    /// completion after a retry can report zero persona context rows.
    ///
    /// # Errors
    /// Missing subject, a slot other than the one of the spec, a bank on the slot
    /// outside the banks of the spec, validation,
    /// crypto, or storage failures.
    fn erase_subject(&self, spec: &SubjectEraseSpec<'_>) -> Result<SubjectEraseOutcome, AmError>;

    /// [`Self::erase_subject`] that also sets `key_destroyed` once this call
    /// observes the subject's key destroyed. The caller then knows of the key
    /// loss when a later step fails and the store can no longer be read, where
    /// [`Self::subject_dek_destroyed`] fails too. A store that leaves it unset
    /// says nothing about the key.
    ///
    /// # Errors
    /// As [`Self::erase_subject`].
    fn erase_subject_noting_key(
        &self,
        spec: &SubjectEraseSpec<'_>,
        _key_destroyed: &mut bool,
    ) -> Result<SubjectEraseOutcome, AmError> {
        self.erase_subject(spec)
    }

    /// The key slots an erasure from `bank_id` that covers `banks` destroys. A
    /// store that does not override it knows only the shared slot.
    ///
    /// # Errors
    /// Storage or key-store failures.
    fn erasure_plan(
        &self,
        bank_id: &str,
        subject_id: &str,
        _banks: &[String],
    ) -> Result<ErasurePlan, AmError> {
        Ok(ErasurePlan::one(bank_id, subject_id))
    }

    /// Refuse what an erasure of `slot` would refuse now, and change nothing: a
    /// bank outside `banks` holds the subject under it, or this key store never
    /// held its key. A caller asks before it records a denial, which cannot be
    /// taken back; the erasure checks again in its own transaction. A store that
    /// does not override it refuses nothing here.
    ///
    /// # Errors
    /// [`ErrorCode::Forbidden`] as above, a subject id that names a reserved
    /// slot, or a key-store or storage failure.
    fn check_erasure(
        &self,
        _subject_id: &str,
        _slot: &str,
        _banks: Option<&[String]>,
    ) -> Result<(), AmError> {
        Ok(())
    }

    /// Refuse an erasure as `bank_id` that would find nothing now, and change
    /// nothing. A caller asks before it records a denial; the erasure checks again
    /// in its own transaction. Persona context counts when `bank_id` is
    /// `request_bank`. A store that does not override it refuses nothing here.
    ///
    /// # Errors
    /// [`ErrorCode::NotFound`] as in [`Self::erase_subject`], or a key-store or
    /// storage failure.
    fn check_found(
        &self,
        _bank_id: &str,
        _subject_id: &str,
        _request_bank: &str,
    ) -> Result<(), AmError> {
        Ok(())
    }

    /// The first step of an erasure of every slot: mark the shared slot shredded,
    /// also when it has no row, so that no bank starts to use it while the other
    /// slots are erased, and blank every sync copy sealed under it. The key in it
    /// is destroyed here when none of `banks` uses the slot; else the erasure of
    /// the bank that uses it destroys the key. `key_destroyed` is set once this
    /// call destroyed the key, also when it returns an error.
    ///
    /// # Errors
    /// [`ErrorCode::Forbidden`] when a bank outside `banks` holds the subject, a
    /// subject id that names a reserved slot, or a key-store or storage failure.
    fn close_shared_slot(
        &self,
        _subject_id: &str,
        _banks: &[String],
        _deleted_at: &str,
        _key_destroyed: &mut bool,
    ) -> Result<(), AmError> {
        Ok(())
    }

    /// True when the DEK `bank_id` uses for the subject has already been destroyed
    /// (negative probe).
    ///
    /// # Errors
    /// KMS provider failures other than a destroyed key.
    fn subject_dek_destroyed(&self, bank_id: &str, subject_id: &str) -> Result<bool, AmError>;

    /// Content-free tombstone rows written for one request (verification aid).
    ///
    /// # Errors
    /// Storage failures.
    fn read_tombstones(
        &self,
        bank_id: &str,
        request_id: &str,
    ) -> Result<Vec<ComplianceTombstoneView>, AmError>;

    /// Every content-free tombstone row in the bank (export provenance).
    ///
    /// # Errors
    /// Storage failures.
    fn list_tombstones(&self, bank_id: &str) -> Result<Vec<ComplianceTombstoneView>, AmError>;
}

/// One bank that holds a data subject, with the key slot it uses for it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SubjectBankSlot {
    /// Bank isolation key.
    pub bank_id: String,
    /// Key-store slot name; the subject id when the bank uses the shared slot.
    pub slot: String,
}

/// Read the live bank set an erasure fans out to for one data subject.
///
/// Kept apart from [`ComplianceStore`] so the coordination seam can take the
/// live set through a `dyn` object without forcing every existing
/// `dyn ComplianceStore` test double to implement this method.
pub trait BankScopeStore: Send + Sync {
    /// The banks an erasure from `bank_id` covers, sorted: that bank plus every
    /// bank [`Self::subject_bank_set`] returns; read from the live rows, never a
    /// configured list.
    ///
    /// # Errors
    /// Storage failures.
    fn erase_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError>;

    /// Every bank that holds the subject under the key slot `bank_id` uses,
    /// sorted. `bank_id` is in it only when it holds the subject; the set is
    /// empty when no bank on that slot does. The slot of one bank gives that
    /// bank alone.
    ///
    /// # Errors
    /// Storage failures.
    fn subject_bank_set(&self, bank_id: &str, subject_id: &str) -> Result<Vec<String>, AmError>;

    /// Every bank that holds the subject, sorted, with the key slot it holds it
    /// under: its items or beliefs, or a key row of its own, live or erased. A
    /// bank also holds the subject under the shared slot while a sync copy there
    /// is sealed under that slot, or is the subject's and the erasure of that
    /// slot covers it, so a bank with a slot of its own can be listed twice.
    ///
    /// # Errors
    /// Storage failures.
    fn subject_bank_slots(&self, subject_id: &str) -> Result<Vec<SubjectBankSlot>, AmError>;
}

/// The banks of `held` that hold the subject under `slot`, in the same order.
pub(crate) fn banks_under(held: Vec<SubjectBankSlot>, slot: &str) -> Vec<String> {
    held.into_iter()
        .filter(|holder| holder.slot == slot)
        .map(|holder| holder.bank_id)
        .collect()
}

/// `banks` (sorted) with `bank_id` added once, still sorted.
pub(crate) fn with_request_bank(mut banks: Vec<String>, bank_id: &str) -> Vec<String> {
    if !banks.iter().any(|bank| bank == bank_id) {
        banks.push(bank_id.to_owned());
        banks.sort();
    }
    banks
}

#[cfg(test)]
#[path = "compliance_store_bank_scope_tests.rs"]
mod compliance_store_bank_scope_tests;

#[cfg(test)]
#[path = "compliance_store_context_store_tests.rs"]
mod compliance_store_context_store_tests;

#[cfg(test)]
#[path = "erase_crash_window_fixtures.rs"]
pub(crate) mod erase_crash_window_fixtures;

#[cfg(test)]
#[path = "erase_crash_window_tests.rs"]
mod erase_crash_window_tests;

#[cfg(test)]
#[path = "compliance_store_erase_distilled_unit_tests.rs"]
mod compliance_store_erase_distilled_unit_tests;

#[cfg(test)]
#[path = "compliance_store_erase_preserve_tests.rs"]
mod compliance_store_erase_preserve_tests;

#[cfg(test)]
#[path = "compliance_store_erase_tests.rs"]
pub(crate) mod compliance_store_erase_tests;

#[cfg(test)]
#[path = "compliance_store_pg_export_read_tests.rs"]
mod compliance_store_pg_export_read_tests;

#[cfg(test)]
#[path = "compliance_store_subject_shred_guard_tests.rs"]
mod compliance_store_subject_shred_guard_tests;

#[cfg(test)]
#[path = "compliance_store_key_store_tests.rs"]
mod compliance_store_key_store_tests;

#[cfg(test)]
#[path = "compliance_store_subject_id_tests.rs"]
mod compliance_store_subject_id_tests;

#[cfg(test)]
#[path = "compliance_store_legacy_subject_tests.rs"]
mod compliance_store_legacy_subject_tests;
