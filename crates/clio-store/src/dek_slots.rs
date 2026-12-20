// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the in-memory DEK slot model and the slot
//! operations over the local key-store database.
//!
//! ## Owns
//! - `KeySlot` and `DekMaterial`, the in-memory key state
//! - `SlotStore`: ensure / lookup / destroy over `local_kms_db`
//! - Conflict-safe key creation and the crypto-shred outcome
//!
//! ## Does not own
//! - The DEK provider trait and its crypto (see `dek`)
//! - The on-disk key-store format and rows (see `local_kms_db`)
//!
//! ## Boundary
//!
//! Changes to how slots are read, created, or shredded should normally require
//! changes here. Changes to the key-store file format should not require
//! changes here.
//!
//! Keep this module focused on the slot model and its operations.

use crate::local_kms_db::{KEY_LEN, KmsDb, PersistedSlot, decode_key, encode_key};
use clio_types::{AmError, ErrorCode};
use rand::Rng;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use zeroize::{Zeroize, Zeroizing};

/// Key bytes for one subject; zeroized when the slot is dropped.
#[derive(Zeroize)]
pub(crate) struct DekMaterial {
    pub(crate) bytes: Zeroizing<[u8; KEY_LEN]>,
}

impl zeroize::ZeroizeOnDrop for DekMaterial {}

/// One subject's key state.
pub(crate) enum KeySlot {
    /// Live key at `version`.
    Active { version: u32, key: DekMaterial },
    /// Crypto-shredded subject; `version` records what was destroyed.
    Destroyed { version: u32 },
}

impl KeySlot {
    fn from_persisted(slot: PersistedSlot) -> Result<Self, AmError> {
        match slot.key_b64 {
            Some(encoded) => Ok(Self::Active {
                version: slot.version,
                key: DekMaterial {
                    bytes: Zeroizing::new(decode_key(&encoded)?),
                },
            }),
            None => Ok(Self::Destroyed {
                version: slot.version,
            }),
        }
    }
}

/// DEK slot operations over the local key-store database.
pub(crate) struct SlotStore {
    db: KmsDb,
}

impl SlotStore {
    /// Open a process-local store (nothing on disk).
    ///
    /// # Errors
    /// The in-memory key store cannot be created.
    pub(crate) fn in_memory() -> Result<Self, AmError> {
        Ok(Self {
            db: KmsDb::in_memory()?,
        })
    }

    /// Open the file-backed store at `path`.
    ///
    /// # Errors
    /// The store cannot be opened, migrated, or has an unsupported version.
    pub(crate) fn open(path: PathBuf) -> Result<Self, AmError> {
        Ok(Self {
            db: KmsDb::open(path)?,
        })
    }

    /// Read a subject's slot; `None` when the subject is absent.
    ///
    /// # Errors
    /// The key store cannot be read.
    pub(crate) fn lookup(&mut self, subject_id: &str) -> Result<Option<KeySlot>, AmError> {
        self.db
            .get(subject_id)?
            .map(KeySlot::from_persisted)
            .transpose()
    }

    /// The subject's active key, creating and persisting a fresh one when the
    /// subject is new.
    ///
    /// Creation is conflict-safe: when another process stores a key for the
    /// same subject first, that key wins; when it shreds the subject first,
    /// this returns `ErasedSubject` instead of resurrecting it.
    ///
    /// # Errors
    /// The subject was shredded, the key store cannot be read or written, or
    /// the slot vanished after the conflict-safe insert.
    pub(crate) fn ensure(
        &mut self,
        subject_id: &str,
    ) -> Result<(u32, Zeroizing<[u8; KEY_LEN]>), AmError> {
        if let Some(slot) = self.lookup(subject_id)? {
            return active_key(slot, subject_id);
        }
        let mut bytes = zeroize::Zeroizing::new([0u8; KEY_LEN]);
        rand::rng().fill_bytes(&mut *bytes);
        self.db
            .insert_if_absent(subject_id, 1, &encode_key(&bytes))?;
        // The insert is conflict-safe, so a row always exists now: either ours
        // or the one a concurrent writer stored (or shredded) first.
        let stored = require_stored_slot(self.lookup(subject_id)?, subject_id)?;
        active_key(stored, subject_id)
    }

    /// True when the subject's key was crypto-shredded. Reads only: an unknown
    /// subject is `false` and gets no key.
    ///
    /// # Errors
    /// The subject id is empty, or the key store cannot be read.
    pub(crate) fn destroyed(&mut self, subject_id: &str) -> Result<bool, AmError> {
        if subject_id.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "subject_id must be non-empty",
            ));
        }
        Ok(matches!(
            self.lookup(subject_id)?,
            Some(KeySlot::Destroyed { .. })
        ))
    }

    /// Mark a subject as crypto-shredded. Irreversible.
    ///
    /// # Errors
    /// The key store cannot be written.
    pub(crate) fn destroy(&mut self, subject_id: &str) -> Result<(), AmError> {
        self.db.shred(subject_id)
    }

    /// The key store's bank-slot tag, without creating it.
    ///
    /// # Errors
    /// The key store cannot be read.
    pub(crate) fn bank_tag(&mut self) -> Result<Option<String>, AmError> {
        self.db.bank_tag()
    }

    /// The key store's bank-slot tag, creating it when missing.
    ///
    /// # Errors
    /// The key store cannot be created, written, or read.
    pub(crate) fn ensure_bank_tag(&mut self) -> Result<String, AmError> {
        self.db.ensure_bank_tag()
    }

    /// Remove a slot, live or destroyed, so its name leaves the store.
    ///
    /// # Errors
    /// The key store cannot be written.
    pub(crate) fn forget(&mut self, subject_id: &str) -> Result<(), AmError> {
        self.db.remove(subject_id)
    }
}

/// Lock a local KMS slot store, recovering the guard after a holder panicked.
///
/// Rows live in SQLite and each mutation is one statement. The connection is
/// the only in-memory cache and is assigned only after a successful open, so an
/// unwind leaves at most a duplicate-insert no-op or a completed shred; both
/// are idempotent. A field adding mutable in-memory state across a fallible
/// step must not rely on this recovery.
pub(crate) fn lock_store(state: &Mutex<SlotStore>) -> MutexGuard<'_, SlotStore> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The active key of a live slot, or the shredded error.
fn active_key(slot: KeySlot, subject_id: &str) -> Result<(u32, Zeroizing<[u8; KEY_LEN]>), AmError> {
    match slot {
        KeySlot::Active { version, key } => Ok((version, key.bytes)),
        KeySlot::Destroyed { .. } => Err(destroyed_error(subject_id)),
    }
}

/// The slot an insert must have left behind; losing it is a storage defect.
fn require_stored_slot(slot: Option<KeySlot>, subject_id: &str) -> Result<KeySlot, AmError> {
    slot.ok_or_else(|| {
        AmError::new(
            ErrorCode::Internal,
            format!("DEK slot for subject `{subject_id}` vanished after the conflict-safe insert"),
        )
    })
}

/// The read-path error for a key store with no usable blind-index slot.
///
/// A missing slot is not "no results": the query cannot derive the digests it
/// has to match, so the search must fail loudly instead of silently returning
/// an empty page. The usual causes are a deleted or wrong key store, or index
/// rows written before the keyed form that have not been reindexed yet.
pub(crate) fn blind_index_key_missing() -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        "the key store for this database holds no lexical blind-index key, so the \
         lexical index cannot be searched; restore the correct key store, then run \
         `clio ops reindex --target lexical` if the index rows are stale",
    )
}

/// The shared crypto-shred error for a destroyed subject.
fn destroyed_error(subject_id: &str) -> AmError {
    AmError::new(
        ErrorCode::ErasedSubject,
        format!("DEK for subject `{subject_id}` has been destroyed"),
    )
}

#[cfg(test)]
#[path = "dek_slots_tests.rs"]
mod tests;
