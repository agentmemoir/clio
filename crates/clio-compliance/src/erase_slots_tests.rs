// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving how one confirmed erasure runs over
//! the key slots of a subject, on both backends.
//!
//! ## Owns
//! - Every slot erased by one request, or the slot of one bank alone
//! - A failed slot, its retry, and the slots finished before it
//! - A first write of a new bank while the run is between two slots
//! - The store fixture that `erase_slots_reach_tests` and
//!   `erase_slots_check_tests` share
//!
//! ## Does not own
//! - Which slots a plan has, and the erasure of one slot (`clio-store`)
//! - The banks a caller may erase (`clio-mcp`)
//!
//! ## Boundary
//!
//! Tests here break when a slot is left out, erased twice, or erased unasked.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::{EraseArgs, EraseEvent, EraseOutcome, EraseSink, EraseVecSink, erase_request};
use crate::erasure_journal::{JournalState, load_journal};
use crate::erasure_retry::erase_confirmed_request;
use crate::inventory_fixture::FixtureDir;
use crate::inventory_pg_support_tests::{pg_checked_url, pg_gate_or_panic};
use crate::subject_request::RequestScope;
use crate::subject_request_store_wiring::subject_request_store_wiring_tests::{
    kms, persist, started_record, wiring_item,
};
use crate::test_unique::unique;
use clio_store::{
    ComplianceStore, DurableRequestStore, LocalEventStore, PeerActionStore, PostgresStore,
    ScopedSchema, SqliteStore, Store, lock_pg_test, probe_postgres, subject_bank_slot,
};
use clio_types::{Actor, AmError, Bank, ErrorCode, OpContext};
use std::path::PathBuf;

#[path = "erase_slots_reach_tests.rs"]
mod erase_slots_reach_tests;

#[path = "erase_slots_check_tests.rs"]
mod erase_slots_check_tests;

#[path = "erase_slots_values_tests.rs"]
mod erase_slots_values_tests;

const REQUEST: &str = "request";
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

trait Backend:
    Store + ComplianceStore + DurableRequestStore + LocalEventStore + PeerActionStore
{
    fn sql(&self, statement: &str);
}

impl Backend for SqliteStore {
    fn sql(&self, statement: &str) {
        self.test_execute(statement).unwrap();
    }
}

impl Backend for PostgresStore {
    fn sql(&self, statement: &str) {
        self.test_execute(statement).unwrap();
    }
}

/// One store, a subject, and an erasure journal.
struct Case<S> {
    store: S,
    subject: String,
    dir: FixtureDir,
}

impl<S: Backend> Case<S> {
    fn new(store: S) -> Self {
        Self {
            store,
            subject: unique("subject"),
            dir: FixtureDir::create(&unique("erase-slots")),
        }
    }

    fn journal(&self) -> PathBuf {
        self.dir.path().join("erasure-journal.json")
    }

    /// Give each bank a slot of its own whose key exists.
    fn own_slots<const N: usize>(&self, banks: [&str; N]) -> [String; N] {
        banks.map(|bank| {
            let slot = subject_bank_slot(kms().as_ref(), bank, &self.subject).unwrap();
            kms().ensure_dek(&slot).unwrap();
            self.store.sql(&format!(
                "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
                 VALUES ('{bank}', '{}', '{slot}', 'unset', 't0')",
                self.subject
            ));
            slot
        })
    }

    fn write(&self, bank: &str) -> Result<String, AmError> {
        let item = wiring_item(bank, &self.subject);
        self.store.create_memory_item(&item, "tester")?;
        Ok(item.id)
    }

    /// Persist the confirmation of `banks`, the first of them the request bank.
    fn confirm(&self, banks: &[&str]) {
        let mut record = started_record(
            REQUEST,
            &RequestScope::Subject {
                bank_id: banks[0].to_owned(),
                subject_id: self.subject.clone(),
            },
        );
        record.peer_banks = banks[1..].iter().map(|bank| (*bank).to_owned()).collect();
        persist(&self.store, &record);
    }

    fn args<'b>(
        &'b self,
        journal: &'b std::path::Path,
        ctx: &'b OpContext,
        sink: &'b dyn EraseSink,
    ) -> EraseArgs<'b> {
        EraseArgs {
            store: &self.store,
            journal_path: journal,
            maint: None,
            ctx,
            subject_id: &self.subject,
            legal_basis: "GDPR_ART_17",
            request_id: REQUEST,
            reason_code: None,
            confirm: true,
            allow_unknown_subject: false,
            salt: &SALT[..],
            timestamp: "2026-01-01T00:00:00Z",
            sink,
        }
    }

    /// Run the confirmed erasure of `banks` from the first of them.
    fn erase(&self, banks: &[&str], sink: &dyn EraseSink) -> Result<EraseOutcome, AmError> {
        let ctx = OpContext::new(Bank::new(banks[0]), Actor::Harness);
        let live: Vec<String> = banks.iter().map(|bank| (*bank).to_owned()).collect();
        erase_confirmed_request(
            &self.store,
            &self.store,
            &self.store,
            REQUEST,
            &self.args(&self.journal(), &ctx, sink),
            &live,
        )
    }

    /// The bank of each denial in the journal, in the order they were recorded. A
    /// marker is no denial: it names no bank at all.
    fn denied(&self) -> Vec<Option<String>> {
        match load_journal(&self.journal()) {
            JournalState::Current(journal) => {
                let mut denials = journal.denials;
                denials.retain(|d| d.bank.is_some() || !d.banks.is_empty());
                denials.into_iter().map(|d| d.bank).collect()
            }
            JournalState::Missing => Vec::new(),
            JournalState::Damaged => panic!("the journal is damaged"),
            JournalState::Unreadable(kind) => panic!("the journal cannot be read: {kind}"),
        }
    }

    fn tombstones(&self, bank: &str) -> usize {
        self.store.read_tombstones(bank, REQUEST).unwrap().len()
    }
}

/// The bank of each erasure event, in order.
fn erased(sink: &EraseVecSink) -> Vec<String> {
    sink.events().into_iter().map(|event| event.bank).collect()
}

/// Two banks with an item, one with a key alone, and a shared key no row names:
/// one request erases them all, each with its own denial and ledger.
fn every_slot<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b", "bank-key"];
    let slots = case.own_slots(banks);
    let items = ["bank-a", "bank-b"].map(|bank| (bank, case.write(bank).unwrap()));
    kms().ensure_dek(&case.subject).unwrap();
    case.confirm(&banks);

    let sink = EraseVecSink::default();
    let outcome = case.erase(&banks, &sink).unwrap();

    assert_eq!(outcome.status, "COMPLETED");
    assert_eq!((outcome.item_count, outcome.tombstones_written), (2, 3));
    assert_eq!(erased(&sink), banks);
    assert_eq!(
        case.denied(),
        [None, Some("bank-a"), Some("bank-b"), Some("bank-key")].map(|b| b.map(str::to_owned))
    );
    for slot in slots.iter().chain([&case.subject]) {
        assert!(kms().dek_destroyed(slot).unwrap(), "{slot}");
    }
    for bank in banks {
        assert_eq!(case.tombstones(bank), 1, "{bank}");
    }
    for (bank, item) in items {
        let read = case.store.get_memory_item(bank, &item).unwrap_err();
        assert_eq!(read.code, ErrorCode::ErasedSubject);
    }
    assert_eq!(case.store.pending_actions().unwrap().len(), 0);
}

/// Runs a step of the test once, after the first slot is erased.
struct AfterFirstSlot<'a> {
    seen: EraseVecSink,
    step: &'a dyn Fn(),
}

impl std::fmt::Debug for AfterFirstSlot<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AfterFirstSlot")
    }
}

impl EraseSink for AfterFirstSlot<'_> {
    fn emit(&self, event: EraseEvent) {
        self.seen.emit(event);
        if self.seen.events().len() == 1 {
            (self.step)();
        }
    }
}

/// The key row of the second bank changes after the first slot is erased, so
/// the second slot is refused. The first stays finished and the retry does the
/// second alone.
fn a_failed_slot<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    let [slot_a, slot_b] = case.own_slots(banks);
    for bank in banks {
        case.write(bank).unwrap();
    }
    case.confirm(&banks);
    let name_slot = |slot: &str| {
        case.store.sql(&format!(
            "UPDATE subject_bank_keys SET slot = '{slot}' WHERE bank_id = 'bank-b'"
        ));
    };

    let first = AfterFirstSlot {
        seen: EraseVecSink::default(),
        step: &|| name_slot("another-slot"),
    };
    let stopped = case.erase(&banks, &first).unwrap();
    assert_eq!(stopped.status, "PROCESSING");
    assert_eq!(stopped.unfinished_code, Some(ErrorCode::Forbidden));
    let reason = stopped.unfinished_reason.unwrap();
    assert!(reason.contains("changed the key slot"), "{reason}");
    assert_eq!(erased(&first.seen), ["bank-a"]);
    assert!(kms().dek_destroyed(&slot_a).unwrap());
    assert!(!kms().dek_destroyed(&slot_b).unwrap());
    assert_eq!(banks.map(|bank| case.tombstones(bank)), [1, 0]);
    assert_eq!(case.store.pending_actions().unwrap().len(), 1);

    name_slot(&slot_b);
    let second = EraseVecSink::default();
    let retried = case.erase(&banks, &second).unwrap();
    assert_eq!(retried.status, "COMPLETED");
    assert_eq!(
        erased(&second),
        ["bank-b"],
        "the first slot is not repeated"
    );
    assert!(kms().dek_destroyed(&slot_b).unwrap());
    assert_eq!(banks.map(|bank| case.tombstones(bank)), [1, 1]);
    assert_eq!(case.denied().len(), 3, "a retry records no denial again");
    assert_eq!(case.store.pending_actions().unwrap().len(), 0);
}

/// A bank that never held the subject writes it after the first slot is erased.
fn a_first_write_between_slots<S: Backend>(case: &Case<S>) {
    let banks = ["bank-a", "bank-b"];
    case.own_slots(banks);
    for bank in banks {
        case.write(bank).unwrap();
    }
    case.confirm(&banks);
    let sink = AfterFirstSlot {
        seen: EraseVecSink::default(),
        step: &|| {
            let refused = case.write("bank-new");
            assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
        },
    };

    let outcome = case.erase(&banks, &sink).unwrap();

    assert_eq!(outcome.status, "COMPLETED");
    assert_eq!(erased(&sink.seen), banks);
    let held = case
        .store
        .list_subject_items("bank-new", &case.subject)
        .unwrap();
    assert!(held.is_empty(), "{held:?}");
}

/// A request of one bank erases the slot of that bank and no other.
fn one_slot<S: Backend>(case: &Case<S>) {
    let [slot_a, slot_b] = case.own_slots(["bank-a", "bank-b"]);
    let [_, item_b] = ["bank-a", "bank-b"].map(|bank| case.write(bank).unwrap());
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let sink = EraseVecSink::default();

    let outcome = erase_request(&case.args(&case.journal(), &ctx, &sink)).unwrap();

    assert_eq!(outcome.status, "COMPLETED");
    assert_eq!(erased(&sink), ["bank-a"]);
    assert_eq!(case.denied(), [Some("bank-a".to_owned())]);
    assert!(kms().dek_destroyed(&slot_a).unwrap());
    assert!(!kms().dek_destroyed(&slot_b).unwrap());
    assert_eq!(case.tombstones("bank-b"), 0);
    let kept = case.store.get_memory_item("bank-b", &item_b).unwrap();
    assert!(kept.is_some());
    case.write("bank-b").unwrap();
}

/// A denial of the slot of a bank without a name would deny no bank: the erasure
/// is refused before the journal and the store change.
fn a_blank_bank<S: Backend>(case: &Case<S>) {
    let [slot] = case.own_slots([" "]);
    let ctx = OpContext::new(Bank::new(" "), Actor::Harness);
    let sink = EraseVecSink::default();
    let refused = erase_request(&case.args(&case.journal(), &ctx, &sink)).unwrap_err();
    assert_eq!(refused.code, ErrorCode::MissingBank);
    assert_eq!(case.denied(), Vec::new());
    assert!(!kms().dek_destroyed(&slot).unwrap());
}

fn on_sqlite(scenario: impl FnOnce(&Case<SqliteStore>)) {
    scenario(&Case::new(SqliteStore::open_in_memory(kms()).unwrap()));
}

fn on_postgres(scenario: impl FnOnce(&Case<PostgresStore>)) {
    let _guard = lock_pg_test();
    let url = pg_checked_url();
    let probed = probe_postgres(&url).map_err(|why| AmError::new(ErrorCode::Internal, why));
    if pg_gate_or_panic("erasure slot Postgres tests", probed).is_none() {
        return;
    }
    let schema = ScopedSchema::new(&url);
    scenario(&Case::new(
        PostgresStore::open(schema.url(), kms()).unwrap(),
    ));
}

#[test]
fn one_request_erases_every_slot_of_a_covered_subject() {
    on_sqlite(every_slot);
}

#[test]
fn postgres_one_request_erases_every_slot_of_a_covered_subject() {
    on_postgres(every_slot);
}

#[test]
fn a_failed_slot_is_retried_alone() {
    on_sqlite(a_failed_slot);
}

#[test]
fn postgres_a_failed_slot_is_retried_alone() {
    on_postgres(a_failed_slot);
}

#[test]
fn a_first_write_between_two_slots_is_refused() {
    on_sqlite(a_first_write_between_slots);
}

#[test]
fn postgres_a_first_write_between_two_slots_is_refused() {
    on_postgres(a_first_write_between_slots);
}

#[test]
fn a_request_of_one_bank_erases_its_slot_alone() {
    on_sqlite(one_slot);
}

#[test]
fn postgres_a_request_of_one_bank_erases_its_slot_alone() {
    on_postgres(one_slot);
}

#[test]
fn a_slot_of_a_blank_bank_is_refused() {
    on_sqlite(a_blank_bank);
}

#[test]
fn postgres_a_slot_of_a_blank_bank_is_refused() {
    on_postgres(a_blank_bank);
}
