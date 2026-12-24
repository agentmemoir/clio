// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the shared erasure-denial test doubles: one
//! in-memory authority that answers verdicts, records denials with a
//! generation, reports its salt fingerprint, and can be made unreadable; one
//! file-backed authority that reads its journal back on every answer; one
//! pausing authority that holds a marker record open so a test can race a pull
//! against it; plus a KMS wrapper that records which subjects it minted a key
//! for or sealed content under.
//!
//! ## Owns
//! - `FakeDenial`: the in-memory `ErasureDenial` implementation and its
//!   inspection helpers (recorded banks, per-subject record count, generation)
//! - `FileDenial`: the file-backed `ErasureDenial` implementation a durability
//!   case reopens from its journal
//! - `PausingDenial`: the authority that pauses one marker record and signals
//!   the pull-guard reads around it
//! - `CountingKms` and `store_with_counting_kms`: key-material observation
//!
//! ## Does not own
//! - The seams they implement (`clio-store` `ErasureDenial`, `DekProvider`)
//! - The guards under test (`denial_guard`) or the routes that call them
//! - The production journal and its owner-only file mechanics: the file-backed
//!   double stores a plain test journal
//!
//! ## Boundary
//!
//! Tests that need an authority or key-material observation use these doubles;
//! they never change them.
//!
//! Keep this module focused on the test doubles.

use clio_store::{
    CiphertextEnvelope, DekProvider, DenialVerdict, ErasureDenial, LocalDevKms, SqliteStore,
};
use clio_types::{AmError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// What a double records one denied key slot under: the subject id for the
/// shared slot, or the bank and the subject id for the slot of one bank.
fn slot_key(subject_id: &str, bank: Option<&str>) -> String {
    bank.map_or_else(
        || subject_id.to_owned(),
        |bank| format!("{bank}\u{1f}{subject_id}"),
    )
}

/// The in-memory authority's recorded state.
#[derive(Default)]
struct State {
    /// One recorded denial per [`slot_key`], in the order its banks were given.
    denials: BTreeMap<String, Vec<String>>,
    /// How many *new* records each subject id cost (a redelivery costs none).
    writes: BTreeMap<String, usize>,
    /// The authority generation, one per recorded denial.
    generation: u64,
}

/// An in-memory erasure-denial authority for tests.
pub(crate) struct FakeDenial {
    state: Mutex<State>,
    fingerprint: String,
    unavailable: AtomicBool,
}

impl FakeDenial {
    /// An authority with the salt fingerprint `fingerprint`.
    pub(crate) fn new(fingerprint: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            fingerprint: fingerprint.to_owned(),
            unavailable: AtomicBool::new(false),
        })
    }

    /// Record a denial of `subject_id` covering `banks`, returning the
    /// generation; a second call for the same subject changes nothing.
    pub(crate) fn deny(&self, subject_id: &str, banks: &[&str]) -> u64 {
        let banks: Vec<String> = banks.iter().map(|bank| (*bank).to_owned()).collect();
        self.record(subject_id, &banks)
            .expect("the fake authority is readable")
    }

    /// Record the serve guard for `bank` the way an applied denial does.
    pub(crate) fn deny_bank(&self, bank: &str) -> u64 {
        self.deny(&crate::denial::denied_bank_marker(bank), &[bank])
    }

    /// Make the authority unreadable: every verdict is unavailable and every
    /// write is refused, a damaged authority that must never read as clear.
    pub(crate) fn damage(&self) {
        self.unavailable.store(true, Ordering::SeqCst);
    }

    /// The salt fingerprint this authority reports.
    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The authority's current generation.
    pub(crate) fn generation(&self) -> u64 {
        self.state.lock().expect("fake denial state").generation
    }

    /// How many new records `subject_id` cost: one for a first denial, zero
    /// for every redelivery.
    pub(crate) fn records_for(&self, subject_id: &str) -> usize {
        self.state
            .lock()
            .expect("fake denial state")
            .writes
            .get(subject_id)
            .copied()
            .unwrap_or(0)
    }

    /// The recorded bank scope for `subject_id`, `None` when not recorded.
    pub(crate) fn banks_for(&self, subject_id: &str) -> Option<Vec<String>> {
        self.state
            .lock()
            .expect("fake denial state")
            .denials
            .get(subject_id)
            .cloned()
    }

    fn record(&self, subject_id: &str, banks: &[String]) -> Result<u64, AmError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(AmError::new(
                ErrorCode::ConfigCorrupt,
                "the fake denial authority is unavailable",
            ));
        }
        let mut state = self.state.lock().expect("fake denial state");
        if state.denials.contains_key(subject_id) {
            // An already-recorded identity makes no change and returns the
            // generation the authority carries, exactly like the seam's
            // contract requires.
            return Ok(state.generation);
        }
        state.denials.insert(subject_id.to_owned(), banks.to_vec());
        *state.writes.entry(subject_id.to_owned()).or_insert(0) += 1;
        state.generation = state.generation.checked_add(1).expect("generation");
        Ok(state.generation)
    }
}

impl ErasureDenial for FakeDenial {
    fn verdict(&self, subject_id: &str, bank: Option<&str>) -> DenialVerdict {
        if self.unavailable.load(Ordering::SeqCst) {
            return DenialVerdict::AuthorityUnavailable;
        }
        let state = self.state.lock().expect("fake denial state");
        if state.denials.contains_key(&slot_key(subject_id, bank)) {
            DenialVerdict::Denied
        } else {
            DenialVerdict::Clear
        }
    }

    fn record_denial(
        &self,
        subject_id: &str,
        bank: Option<&str>,
        banks: &[String],
    ) -> Result<u64, AmError> {
        self.record(&slot_key(subject_id, bank), banks)
    }

    fn salt_fingerprint(&self) -> String {
        self.fingerprint.clone()
    }
}

/// The journal file's recorded state.
#[derive(Default, Deserialize, Serialize)]
struct JournalFile {
    /// One recorded denial per [`slot_key`], in the order its banks were given.
    denials: BTreeMap<String, Vec<String>>,
    /// The authority generation, one per distinct recorded denial.
    generation: u64,
}

/// A file-backed erasure-denial authority for tests: every record is written
/// to the JSON journal at its path and every answer is read back from that
/// file, so a reopened authority answers from the file alone. The file is a
/// plain test journal, never the owner-only production format.
pub(crate) struct FileDenial {
    journal: PathBuf,
    fingerprint: String,
}

impl FileDenial {
    /// An authority over the journal at `journal`, reporting `fingerprint`.
    pub(crate) fn new(journal: PathBuf, fingerprint: &str) -> Arc<Self> {
        Arc::new(Self {
            journal,
            fingerprint: fingerprint.to_owned(),
        })
    }

    /// The journal's state: a missing file is a fresh authority, and an
    /// unreadable or damaged file is an error that must never read as clear.
    fn load(&self) -> Result<JournalFile, AmError> {
        match fs::read(&self.journal) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                AmError::new(
                    ErrorCode::ConfigCorrupt,
                    format!("the file denial journal is damaged: {e}"),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(JournalFile::default()),
            Err(e) => Err(AmError::new(
                ErrorCode::ConfigCorrupt,
                format!("the file denial journal is unreadable: {e}"),
            )),
        }
    }
}

impl ErasureDenial for FileDenial {
    fn verdict(&self, subject_id: &str, bank: Option<&str>) -> DenialVerdict {
        match self.load() {
            Ok(state) if state.denials.contains_key(&slot_key(subject_id, bank)) => {
                DenialVerdict::Denied
            }
            Ok(_) => DenialVerdict::Clear,
            Err(_) => DenialVerdict::AuthorityUnavailable,
        }
    }

    fn record_denial(
        &self,
        subject_id: &str,
        bank: Option<&str>,
        banks: &[String],
    ) -> Result<u64, AmError> {
        let slot = slot_key(subject_id, bank);
        let mut state = self.load()?;
        let known = state.denials.contains_key(&slot);
        if !known {
            state.denials.insert(slot, banks.to_vec());
            state.generation = state.generation.checked_add(1).expect("generation");
            let bytes = serde_json::to_vec(&state).expect("serialize the file denial journal");
            fs::write(&self.journal, bytes).map_err(|e| {
                AmError::new(
                    ErrorCode::ConfigCorrupt,
                    format!("the file denial journal is unwritable: {e}"),
                )
            })?;
        }
        Ok(state.generation)
    }

    fn salt_fingerprint(&self) -> String {
        self.fingerprint.clone()
    }
}

/// An authority that pauses the first record of one bank's serve marker until
/// a test releases it, and reports each pull-guard verdict read for that
/// marker. It lets a push-during-pull race test start a pull while the
/// recording push still holds the bank lock.
pub(crate) struct PausingDenial {
    inner: Arc<FakeDenial>,
    marker: String,
    entered: Sender<()>,
    guard: Sender<()>,
    paused: AtomicBool,
    released: Mutex<bool>,
    release: Condvar,
}

impl PausingDenial {
    /// Wrap `inner`, pausing the record of `marker`. Returns the authority, the
    /// record-entered signal, and the guard-verdict signal.
    pub(crate) fn new(
        inner: Arc<FakeDenial>,
        marker: &str,
    ) -> (Arc<Self>, Receiver<()>, Receiver<()>) {
        let (entered, entered_rx) = mpsc::channel();
        let (guard, guard_rx) = mpsc::channel();
        let authority = Arc::new(Self {
            inner,
            marker: marker.to_owned(),
            entered,
            guard,
            paused: AtomicBool::new(false),
            released: Mutex::new(false),
            release: Condvar::new(),
        });
        (authority, entered_rx, guard_rx)
    }

    /// Release the paused marker record; a no-op when it never paused.
    pub(crate) fn release(&self) {
        *self.released.lock().expect("release gate") = true;
        self.release.notify_all();
    }
}

impl ErasureDenial for PausingDenial {
    fn verdict(&self, subject_id: &str, bank: Option<&str>) -> DenialVerdict {
        if subject_id == self.marker {
            let _ = self.guard.send(());
        }
        self.inner.verdict(subject_id, bank)
    }

    fn record_denial(
        &self,
        subject_id: &str,
        bank: Option<&str>,
        banks: &[String],
    ) -> Result<u64, AmError> {
        if subject_id == self.marker && !self.paused.swap(true, Ordering::SeqCst) {
            let _ = self.entered.send(());
            let mut released = self.released.lock().expect("release gate");
            while !*released {
                released = self.release.wait(released).expect("release gate");
            }
        }
        self.inner.record_denial(subject_id, bank, banks)
    }

    fn salt_fingerprint(&self) -> String {
        self.inner.salt_fingerprint()
    }
}

/// A DEK provider that delegates to an inner provider and records the subjects
/// it minted a key for or sealed content under, so a test can assert that a
/// refused mutation minted nothing.
pub(crate) struct CountingKms {
    inner: Arc<dyn DekProvider>,
    minted: Mutex<BTreeSet<String>>,
    sealed: Mutex<BTreeSet<String>>,
}

impl CountingKms {
    /// Wrap `inner`.
    pub(crate) fn new(inner: Arc<dyn DekProvider>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            minted: Mutex::new(BTreeSet::new()),
            sealed: Mutex::new(BTreeSet::new()),
        })
    }

    /// Whether a DEK was minted for `subject_id`.
    pub(crate) fn minted_for(&self, subject_id: &str) -> bool {
        names(&self.minted.lock().expect("counting kms"), subject_id)
    }

    /// Whether content was sealed for `subject_id`.
    pub(crate) fn sealed_for(&self, subject_id: &str) -> bool {
        names(&self.sealed.lock().expect("counting kms"), subject_id)
    }
}

/// Whether `slots` holds the shared slot of `subject_id` or one of a bank, whose
/// name ends with the subject.
fn names(slots: &BTreeSet<String>, subject_id: &str) -> bool {
    let of_bank = format!(":{subject_id}");
    slots
        .iter()
        .any(|slot| slot == subject_id || slot.ends_with(&of_bank))
}

impl DekProvider for CountingKms {
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }

    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.minted
            .lock()
            .expect("counting kms")
            .insert(subject_id.to_owned());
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
        self.sealed
            .lock()
            .expect("counting kms")
            .insert(subject_id.to_owned());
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
        self.inner.destroy_dek(subject_id)
    }

    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

/// An in-memory store over a local KMS wrapped by [`CountingKms`], so a test
/// can assert whether key material was minted for one subject.
pub(crate) fn store_with_counting_kms() -> (Arc<SqliteStore>, Arc<CountingKms>) {
    let kms = CountingKms::new(Arc::new(LocalDevKms::new()));
    let store = Arc::new(
        SqliteStore::open_in_memory(Arc::clone(&kms) as Arc<dyn DekProvider>).expect("sqlite open"),
    );
    (store, kms)
}
