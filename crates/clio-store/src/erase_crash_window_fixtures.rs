// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key provider that stops an erasure at its
//! key destruction and reports what is durable there.
//!
//! ## Owns
//! - `DestroyWindow`, which reads the shred marker of the slot from a second
//!   connection, and refuses or fails a destroy on request
//! - `Scratch`, the directory of an on-disk store
//!
//! ## Does not own
//! - The scenarios (`erase_crash_window_tests`, `sqlite_erase_slot_tests`)
//!
//! ## Boundary
//!
//! Changes to how a test stops an erasure at the key destruction should
//! normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::dek::{CiphertextEnvelope, DekProvider};
use crate::erase_test_support::local_kms;
use clio_types::{AmError, ErrorCode};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A scratch directory that is removed when the test ends, including on panic.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new() -> Self {
        Self(crate::test_unique::scratch_dir("clio-erase-crash-window"))
    }

    pub(crate) fn db(&self) -> PathBuf {
        self.0.join("store.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// DEK provider that wraps the local KMS and reports what the erasure has made
/// durable at the moment it asks for the key destruction.
///
/// With `store_path` set, the destroy reads the shred marker of the slot from a
/// second connection on that file and checks it is already committed: under an
/// ordering that destroys the key before the marker commits, the marker is not
/// yet visible to another connection. `refuse_until` names the last 1-based
/// call that fails without touching the key, the shape of a provider that
/// refuses a destroy while the key is still live. `fail_after` names the
/// 1-based call whose destroy runs and then reports a failure, the shape of a
/// provider that destroys the key and then loses the acknowledgement.
pub(crate) struct DestroyWindow {
    inner: Arc<dyn DekProvider>,
    store_path: Option<PathBuf>,
    pub(crate) refuse_until: AtomicUsize,
    pub(crate) fail_after: AtomicUsize,
    pub(crate) destroy_calls: AtomicUsize,
}

impl DestroyWindow {
    pub(crate) fn on_disk(path: &Path) -> Arc<Self> {
        Arc::new(Self {
            inner: local_kms(),
            store_path: Some(path.to_path_buf()),
            refuse_until: AtomicUsize::new(0),
            fail_after: AtomicUsize::new(0),
            destroy_calls: AtomicUsize::new(0),
        })
    }

    /// A destroy that refuses without destroying the key up to and including
    /// its `refuse_calls`-th call, then destroys it; later calls succeed.
    pub(crate) fn refusing_until(refuse_calls: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: local_kms(),
            store_path: None,
            refuse_until: AtomicUsize::new(refuse_calls),
            fail_after: AtomicUsize::new(0),
            destroy_calls: AtomicUsize::new(0),
        })
    }

    /// A destroy that refuses without destroying until its `fail_on_call`-th
    /// call, then destroys the key and reports a failure; later calls succeed.
    /// Call 1 is a first attempt, call 2 a retry over the committed marker.
    pub(crate) fn failing_after_once(fail_on_call: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: local_kms(),
            store_path: None,
            refuse_until: AtomicUsize::new(fail_on_call.saturating_sub(1)),
            fail_after: AtomicUsize::new(fail_on_call),
            destroy_calls: AtomicUsize::new(0),
        })
    }

    pub(crate) fn as_provider(self: &Arc<Self>) -> Arc<dyn DekProvider> {
        Arc::clone(self) as Arc<dyn DekProvider>
    }
}

impl DekProvider for DestroyWindow {
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }

    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.inner.blind_index_key()
    }

    fn ensure_blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.inner.ensure_blind_index_key()
    }
    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
        self.inner.bank_slot_tag()
    }
    fn ensure_bank_slot_tag(&self) -> Result<String, AmError> {
        self.inner.ensure_bank_slot_tag()
    }

    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        self.inner.encrypt(field, row_id, subject_id, plaintext)
    }

    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        self.inner.decrypt(field, row_id, envelope)
    }

    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        let call = self.destroy_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(path) = &self.store_path {
            // The marker must be durable before this irreversible call, so a
            // crash cannot leave a destroyed key with no marker behind it. The
            // reader is a plain read-write open made read-only by `query_only`:
            // it sees only committed state, writes nothing, and takes no write
            // lock, so it cannot contend with a lock this call must not hold.
            let reader = rusqlite::Connection::open(path)
                .expect("open a reader on the store file while the destroy is pending");
            reader
                .execute_batch("PRAGMA query_only = ON")
                .expect("make the reader read-only");
            let marker: (String, Option<String>) = reader
                .query_row(
                    "SELECT status, shredded_at FROM subject_keys WHERE subject_id = ?1
                     UNION ALL SELECT status, shredded_at FROM subject_bank_keys
                     WHERE slot = ?1",
                    [subject_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("the shred marker is committed before the destroy");
            assert_eq!(marker.0, "shredded", "the committed marker says shredded");
            assert!(
                marker.1.is_some(),
                "the committed marker carries shredded_at"
            );
        }
        if call <= self.refuse_until.load(Ordering::SeqCst) {
            return Err(AmError::new(
                ErrorCode::Internal,
                "the provider refused this destroy",
            ));
        }
        self.inner.destroy_dek(subject_id)?;
        if call == self.fail_after.load(Ordering::SeqCst) {
            return Err(AmError::new(
                ErrorCode::Internal,
                "the provider failed after destroying the key",
            ));
        }
        Ok(())
    }

    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}
