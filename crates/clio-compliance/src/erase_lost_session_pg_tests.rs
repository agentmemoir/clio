// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a PostgreSQL erasure reports when the
//! store's session ends at the key destruction, so that no later step and no
//! probe can read the database. Test-only: never compiled into production
//! builds.
//!
//! ## Owns
//! - The key store that ends the session at its first destroy
//! - The `PROCESSING` answer after a destroyed key and the plain error after a
//!   refused one
//!
//! ## Does not own
//! - The erasure workflow (`erase.rs`) and its failing-store double
//!   (`erase_failure_tests.rs`)
//! - The erasure transactions (`clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when a lost session changes what an erasure says about the
//! key; they never change it.
//!
//! Keep this module focused on the lost session.

use crate::erase::{EraseArgs, EraseOutcome, EraseVecSink, erase_request};
use crate::inventory_fixture::{FixtureDir, semantic_item};
use crate::inventory_pg_support_tests::{pg_checked_url, pg_gate_or_panic};
use crate::test_unique::unique;
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    CiphertextEnvelope, DekProvider, LocalDevKms, PgTestGuard, PostgresStore, ScopedSchema, Store,
    Zeroizing, lock_pg_test, probe_postgres,
};
use clio_types::{Actor, AmError, Bank, ErrorCode, OpContext};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A key store whose first destroy ends the sessions named `app`.
struct LostSession {
    inner: LocalDevKms,
    base_url: String,
    app: String,
    /// Whether that first destroy refuses and keeps the key.
    refuses: bool,
    armed: AtomicBool,
}

impl DekProvider for LostSession {
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        let first = self.armed.swap(false, Ordering::SeqCst);
        if !(first && self.refuses) {
            self.inner.destroy_dek(subject_id)?;
        }
        if first {
            // The call waits until the session is gone. It stays out of the
            // `WHERE` clause, where it could run for the sessions of others.
            let ended = ScopedSchema::new(&self.base_url)
                .query_value(&format!(
                    "SELECT count(pg_terminate_backend(pid, 10000))::text
                     FROM pg_stat_activity WHERE application_name = '{}'",
                    self.app
                ))
                .expect("end the store's session");
            assert_eq!(ended.as_deref(), Some("1"), "one session ends");
            if self.refuses {
                return Err(AmError::new(ErrorCode::Internal, "refused destroy"));
            }
        }
        Ok(())
    }

    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.inner.ensure_dek(subject_id)
    }
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.inner.dek_held(subject_id)
    }
    fn blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.inner.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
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
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.inner.diagnose_masked(subject_id)
    }
}

/// One seeded bank and subject, and the key store that ends the session.
pub(crate) struct Fixture {
    schema: ScopedSchema,
    kms: Arc<LostSession>,
    pub(crate) bank: String,
    /// A second bank, which is on the shared slot.
    pub(crate) other_bank: String,
    pub(crate) subject: String,
    /// The slot the bank uses for the subject.
    slot: String,
    pub(crate) dir: FixtureDir,
}

impl Fixture {
    /// The shared test database and its lock, or `None` when the run opted out.
    pub(crate) fn database() -> Option<(PgTestGuard, String)> {
        let guard = lock_pg_test();
        let url = pg_checked_url();
        let probed = probe_postgres(&url)
            .map(|_| (guard, url))
            .map_err(|reason| AmError::new(ErrorCode::Internal, reason));
        pg_gate_or_panic("erasure lost-session Postgres tests", probed)
    }

    pub(crate) fn new(base_url: &str, own_slot: bool, refuses: bool) -> Self {
        let subject = unique("subject");
        let fixture = Self {
            schema: ScopedSchema::new(base_url),
            kms: Arc::new(LostSession {
                inner: LocalDevKms::new(),
                base_url: base_url.to_owned(),
                app: unique("lost"),
                refuses,
                armed: AtomicBool::new(true),
            }),
            bank: unique("bank"),
            other_bank: unique("other-bank"),
            slot: if own_slot {
                unique("own-slot")
            } else {
                subject.clone()
            },
            subject,
            dir: FixtureDir::create(&unique("lost-session")),
        };
        let store = fixture.open("seed");
        if own_slot {
            fixture
                .schema
                .execute(&format!(
                    "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
                     VALUES ('{}', '{}', '{}', 'unset', 't0')",
                    fixture.bank, fixture.subject, fixture.slot
                ))
                .expect("give the bank its own slot");
        }
        let banks = [fixture.bank.clone(), fixture.other_bank.clone()];
        // The other bank keeps the shared slot open in the own-slot case.
        let on_shared = if own_slot { &banks[1..] } else { &banks[..] };
        let on_shared: Vec<&str> = on_shared.iter().map(String::as_str).collect();
        fixture
            .schema
            .execute(&on_shared_slot(&on_shared, &fixture.subject))
            .expect("put the banks on the shared slot");
        for bank in &banks {
            store
                .create_memory_item(
                    &semantic_item(&unique("item"), bank, &fixture.subject),
                    "tester",
                )
                .expect("seed an item");
        }
        fixture
    }

    pub(crate) fn open(&self, app: &str) -> PostgresStore {
        let url = format!("{}&application_name={app}", self.schema.url());
        PostgresStore::open(&url, Arc::clone(&self.kms) as Arc<dyn DekProvider>)
            .expect("open the store")
    }

    /// The store whose session ends at the first destroy.
    pub(crate) fn open_lost(&self) -> PostgresStore {
        self.open(&self.kms.app)
    }

    /// Whether the key of the subject's slot, or of the shared one, is destroyed.
    pub(crate) fn key_lost(&self) -> bool {
        [&self.slot, &self.subject]
            .into_iter()
            .any(|slot| self.kms.dek_destroyed(slot).expect("read the key store"))
    }

    fn erase(&self, store: &PostgresStore, sink: &EraseVecSink) -> Result<EraseOutcome, AmError> {
        static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);
        erase_request(&EraseArgs {
            store,
            journal_path: &self.dir.path().join("erasure-journal.json"),
            maint: None,
            ctx: &OpContext::new(Bank::new(self.bank.clone()), Actor::Harness),
            subject_id: &self.subject,
            legal_basis: "GDPR_ART_17",
            request_id: "req-lost-session",
            reason_code: None,
            confirm: true,
            allow_unknown_subject: false,
            salt: &SALT[..],
            timestamp: "2026-09-17T11:00:00Z",
            sink,
        })
    }
}

/// The key is gone and the session with it: the answer is `PROCESSING` for a
/// bank on the shared slot and for a bank on its own, and the same request
/// completes over a new session.
#[test]
fn postgres_a_session_lost_after_the_destroy_reports_processing() {
    let Some((_guard, url)) = Fixture::database() else {
        return;
    };
    for own_slot in [false, true] {
        let fixture = Fixture::new(&url, own_slot, false);
        let sink = EraseVecSink::default();
        let lost = fixture
            .erase(&fixture.open_lost(), &sink)
            .expect("a destroyed key is never a plain failure");
        assert_eq!(lost.status, "PROCESSING", "own slot: {own_slot}");
        assert_eq!(sink.events().len(), 1);
        assert!(fixture.kms.dek_destroyed(&fixture.slot).unwrap());
        assert_eq!(
            fixture.kms.dek_destroyed(&fixture.subject).unwrap(),
            !own_slot,
            "an own slot leaves the shared key alone"
        );

        let retried = fixture
            .erase(&fixture.open("retry"), &sink)
            .expect("the retry completes");
        assert_eq!(retried.status, "COMPLETED", "own slot: {own_slot}");
    }
}

/// A destroy that kept the key is a plain failure, also when the session is
/// lost with it.
#[test]
fn postgres_a_session_lost_at_a_refused_destroy_reports_the_error() {
    let Some((_guard, url)) = Fixture::database() else {
        return;
    };
    let fixture = Fixture::new(&url, false, true);
    let sink = EraseVecSink::default();
    let err = fixture
        .erase(&fixture.open_lost(), &sink)
        .expect_err("a live key is not PROCESSING");
    assert_eq!(err.message, "refused destroy");
    assert!(!fixture.kms.dek_destroyed(&fixture.slot).unwrap());
    assert_eq!(sink.events().len(), 0);
}
