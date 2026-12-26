// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving on PostgreSQL what the SQLite slot
//! scenarios prove about an erasure, and what two erasures at one time leave.
//!
//! ## Owns
//! - The PostgreSQL form of `EraseStore`
//! - One run of each scenario of `sqlite_erase_slot_tests` and
//!   `sqlite_erase_slot_copies_tests`, each store in a private schema
//! - Two erasures of one bank and subject that wait for the same lock
//!
//! ## Does not own
//! - The scenarios and their assertions (those modules)
//! - Two erasures of the shared slot (`postgres_erase_retry_tests`)
//!
//! ## Boundary
//!
//! A scenario added for one backend should normally add a run here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::compliance_store::erase_crash_window_fixtures::DestroyWindow;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_ledger::erase_ledger_tests as ledger;
use crate::erase_test_support::{local_kms, spec, unique};
use crate::erasure_plan::erasure_plan_tests as plans;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{connect, session_of};
use crate::sealed_copies::sealed_copies_tests as sealed;
use crate::sqlite_erase_slot::sqlite_erase_slot_copies_tests as copies;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::{EraseStore, Open, fill};
use crate::sqlite_erase_slot::sqlite_erase_slot_tests as slots;
use crate::subject_slot::subject_slot_fixtures::{NO_REFS, SlotStore, give_own_key, shared_refs};
use crate::subject_slot::subject_slot_tests::assert_values_read_back;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl EraseStore for PostgresStore {
    fn bank_rows(&self, bank: &str) -> Vec<String> {
        let tables = self.strings(
            "SELECT table_name::text FROM information_schema.columns
             WHERE table_schema = current_schema() AND column_name = $1",
            "bank_id",
        );
        assert!(tables.contains(&"items".to_owned()), "{tables:?}");
        let mut found: Vec<String> = tables
            .iter()
            .flat_map(|table| {
                let rows =
                    format!("SELECT '{table} ' || t::text FROM \"{table}\" t WHERE bank_id = $1");
                self.strings(&rows, bank)
            })
            .collect();
        found.sort();
        found
    }
}

/// Run `scenario` with an opener that gives every store a private schema. The
/// run holds the shared-database test lock, and the schemas go after the stores.
fn run(scenario: impl FnOnce(Open<'_, PostgresStore>)) {
    let _guard = crate::lock_pg_test();
    let schemas = RefCell::new(Vec::new());
    scenario(&|kms| {
        let schema = ScopedSchema::new(&base_url());
        let store = PostgresStore::open(schema.url(), kms).unwrap();
        schemas.borrow_mut().push(schema);
        store
    });
}

#[test]
fn an_erasure_under_an_own_slot_leaves_the_other_bank_untouched() {
    run(slots::own_slot_alone);
}

#[test]
fn an_interrupted_erasure_under_an_own_slot_completes_on_a_retry() {
    run(|open| {
        let window = DestroyWindow::refusing_until(1);
        slots::interrupted_own_slot(open, &open(window.as_provider()), &window);
    });
}

#[test]
fn a_retry_over_a_destroyed_own_slot_completes() {
    run(slots::retry_over_a_destroyed_slot);
}

#[test]
fn an_erasure_under_the_shared_slot_covers_every_bank_on_it() {
    run(slots::every_bank_on_the_shared_slot);
}

#[test]
fn the_shared_slot_and_an_own_slot_are_erased_apart() {
    run(slots::shared_and_own_slot_apart);
}

#[test]
fn a_subject_of_another_bank_is_answered_like_an_unknown_one() {
    run(slots::subject_of_another_bank);
}

#[test]
fn a_check_before_a_denial_has_the_answer_of_the_erasure() {
    run(slots::check_before_a_denial);
}

#[test]
fn an_own_slot_of_another_key_store_is_refused() {
    run(slots::slot_of_another_key_store);
}

#[test]
fn a_slot_with_one_live_key_row_is_not_already_erased() {
    run(slots::slot_with_one_live_key_row);
}

#[test]
fn sync_copies_are_blanked_only_in_covered_banks() {
    run(copies::copies_of_covered_banks);
}

#[test]
fn a_bank_whose_key_row_names_the_shared_slot_loses_its_copies() {
    run(copies::copies_of_a_bank_named_on_the_shared_slot);
}

#[test]
fn a_sync_copy_is_erasable_from_its_own_bank_only() {
    run(copies::copy_erasable_from_its_bank);
}

#[test]
fn each_bank_of_one_request_has_its_own_ledger() {
    run(ledger::one_ledger_for_each_bank);
}

#[test]
fn a_repeat_over_a_ledger_of_an_earlier_build_adds_no_row() {
    run(ledger::a_repeat_over_an_earlier_ledger);
}

#[test]
fn a_shared_erasure_blanks_shared_copies_in_a_bank_with_its_own_slot() {
    run(sealed::shared_copies_in_an_own_slot_bank);
}

#[test]
fn an_erasure_of_one_bank_keeps_copies_under_the_shared_slot() {
    run(sealed::an_own_slot_erasure_keeps_shared_copies);
}

#[test]
fn an_erasure_of_one_bank_clears_its_content_under_another_key() {
    run(sealed::an_own_slot_erasure_clears_content_under_another_key);
}

#[test]
fn a_sealed_copy_or_a_held_key_is_erasable_without_rows() {
    run(sealed::a_copy_or_a_key_is_content);
}

#[test]
fn a_closed_shared_slot_takes_no_first_write() {
    run(plans::closing_the_shared_slot);
}

#[test]
fn a_new_holder_or_a_changed_slot_is_refused() {
    run(plans::a_changed_holder_is_refused);
}

#[test]
fn a_push_after_an_erasure_sends_only_what_its_bank_still_reads() {
    run(copies::push_after_an_erasure);
}

/// Erase `subject` from `bank` through two stores at one time and return the
/// tombstones each of the two wrote, in order of size. A third session holds the subject lock
/// until both erasures wait for it, so neither ends before the other starts.
fn erase_twice(
    stores: &[PostgresStore; 2],
    bank: &str,
    subject: &str,
    requests: [&str; 2],
) -> [usize; 2] {
    let mut holder = connect();
    let mut tx = holder.transaction().unwrap();
    lock_subject_write_tx(&mut tx, subject).unwrap();
    let session = session_of(&mut tx);
    std::thread::scope(|scope| {
        let erasures = [0, 1].map(|i| {
            let (store, request) = (&stores[i], requests[i]);
            scope.spawn(move || store.erase_subject(&spec(bank, subject, request)))
        });
        let mut observer = connect();
        let deadline = Instant::now() + Duration::from_secs(30);
        let waiting = loop {
            let waiting: i64 = observer
                .query_one(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
                    &[&session],
                )
                .unwrap()
                .get(0);
            if waiting == 2 || Instant::now() > deadline {
                break waiting;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        tx.commit().unwrap();
        let ended = erasures.map(|erasure| erasure.join().unwrap());
        assert_eq!(waiting, 2, "both erasures wait for the subject: {ended:?}");
        let mut written = ended.map(|outcome| outcome.unwrap().tombstones_written);
        written.sort_unstable();
        written
    })
}

/// Two erasures of one own slot at one time leave one marked row and one
/// destroyed key, and the other bank keeps the subject. Two requests both
/// write a ledger; one request sent twice has one ledger.
#[test]
fn two_erasures_of_one_own_slot_at_one_time_leave_one_result() {
    let _guard = crate::lock_pg_test();
    for (requests, ledgers) in [(["first", "second"], 2), (["same", "same"], 1)] {
        let schema = ScopedSchema::new(&base_url());
        let kms = local_kms();
        let open = || PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap();
        let store = open();
        let subject = unique("subject");
        let slots = ["bank-a", "bank-b"].map(|bank| give_own_key(&store, bank, &subject));
        for bank in ["bank-a", "bank-b"] {
            fill(&store, bank, &subject);
        }
        // An open rewrites old timestamps, so the rows are read after the last one.
        let racing = [open(), open()];
        let rows = store.bank_rows("bank-b");
        let items = store.list_subject_items("bank-a", &subject).unwrap().len();

        let written = erase_twice(&racing, "bank-a", &subject, requests);

        let expected = if ledgers == 2 { items } else { 0 };
        assert_eq!(written, [expected, items], "{requests:?}");
        let status = "SELECT status FROM subject_bank_keys WHERE bank_id = $1";
        assert_eq!(store.strings(status, "bank-a"), ["shredded"]);
        assert_eq!(shared_refs(&store, &subject), NO_REFS);
        assert!(kms.dek_destroyed(&slots[0]).unwrap());
        assert!(!kms.dek_destroyed(&slots[1]).unwrap());
        for request in requests {
            let ledger = store.read_tombstones("bank-a", request).unwrap();
            assert_eq!(ledger.len(), items, "{request}");
        }
        assert_eq!(store.bank_rows("bank-b"), rows);
        assert_values_read_back(&store, "bank-b");
    }
}
