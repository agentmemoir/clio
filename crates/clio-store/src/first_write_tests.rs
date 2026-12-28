// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which key slot the first write of a
//! subject in a bank creates, on both backends.
//!
//! ## Owns
//! - The scenarios of new, shared, erased and denied subjects
//! - Two first writers of one pair, and a first write that failed
//!
//! ## Does not own
//! - The slot each later kind of write seals under (`subject_slot_tests`)
//! - The copy of the key store (`snapshot_slots_tests`)
//!
//! ## Boundary
//!
//! Changes to which slot a pair starts with should normally require changes here.
//! Changes to how a slot is erased should not.
//!
//! Keep this module focused on the first write of a pair.

use crate::bank_slot::subject_bank_slot;
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{as_released, on_shared_slot, spec};
use crate::erasure_denial::{DenialCheck, DenialVerdict};
use crate::erasure_plan::DeniedSlot;
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sealed_copies::sealed_copies_tests::sealed;
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::EraseStore;
use crate::subject_slot::subject_slot_fixtures::{
    NO_REFS, SlotStore, belief, envelope_slots, on_sqlite, semantic, shared_refs, shred_shared_key,
};
use crate::test_unique::unique;
use clio_types::ErrorCode;
use std::sync::{Arc, Barrier};

/// A backend whose first writes can ask a denial check.
trait FirstWrites: SlotStore + ComplianceStore {
    fn deny_with(&mut self, check: DenialCheck);
}

impl FirstWrites for SqliteStore {
    fn deny_with(&mut self, check: DenialCheck) {
        self.set_denial_check(Some(check));
    }
}

impl FirstWrites for PostgresStore {
    fn deny_with(&mut self, check: DenialCheck) {
        self.set_denial_check(Some(check));
    }
}

/// One subject and three banks, new in each run.
struct Names {
    subject: String,
    banks: [String; 3],
}

impl Names {
    fn new() -> Self {
        Self {
            subject: unique("s"),
            banks: ["a", "b", "c"].map(unique),
        }
    }
}

/// Write one item of `subject` in `bank` and give its id.
fn write(store: &impl SlotStore, bank: &str, subject: &str) -> Result<String, ErrorCode> {
    let new = semantic(bank, subject, &unique("item"));
    store
        .create_memory_item(&new, "agent")
        .map(|()| new.id)
        .map_err(|err| err.code)
}

fn reads(store: &impl SlotStore, bank: &str, id: &str) -> bool {
    store
        .get_memory_item(bank, id)
        .is_ok_and(|item| item.is_some())
}

/// The slot in each key row of `subject`, by bank.
fn rows(store: &impl SlotStore, subject: &str) -> Vec<String> {
    store.strings(
        "SELECT bank_id || '=' || slot FROM subject_bank_keys WHERE subject_id = $1 ORDER BY 1",
        subject,
    )
}

fn own(store: &impl SlotStore, bank: &str, subject: &str) -> String {
    subject_bank_slot(store.keys(), bank, subject).unwrap()
}

/// The slots every stored envelope of `bank` names, each once.
fn sealed_under(store: &impl SlotStore, bank: &str) -> Vec<String> {
    let mut slots = envelope_slots(store, bank);
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// Erase the slot of `bank` alone, as a caller bound to it does.
fn erase_own(store: &impl FirstWrites, bank: &str, subject: &str) {
    let slot = own(store, bank, subject);
    let banks = [bank.to_owned()];
    let mut spec = spec(bank, subject, "request");
    spec.slot = Some(DeniedSlot {
        slot: &slot,
        value_banks: &banks,
    });
    spec.banks = Some(&banks);
    store.erase_subject(&spec).unwrap();
}

fn each_bank_gets_a_slot_of_its_own<S: FirstWrites>(open: &dyn Fn() -> S) {
    let store = open();
    for order in [[0, 1], [1, 0]] {
        let Names { subject, banks } = Names::new();
        let ids = order.map(|at| (at, write(&store, &banks[at], &subject).unwrap()));
        for (at, id) in &ids {
            let bank = &banks[*at];
            assert!(reads(&store, bank, id));
            assert_eq!(sealed_under(&store, bank), [own(&store, bank, &subject)]);
        }
        let expected =
            [0, 1].map(|at| format!("{}={}", banks[at], own(&store, &banks[at], &subject)));
        assert_eq!(rows(&store, &subject), expected, "{order:?}");
        assert_eq!(shared_refs(&store, &subject), NO_REFS);
        assert!(!store.keys().dek_held(&subject).unwrap());
    }
}

fn an_erasure_in_one_bank_leaves_the_other<S: FirstWrites>(open: &dyn Fn() -> S) {
    let store = open();
    let Names { subject, banks } = Names::new();
    let [a, b, _] = &banks;
    let erased = write(&store, a, &subject).unwrap();
    let kept = write(&store, b, &subject).unwrap();

    erase_own(&store, a, &subject);

    assert!(!reads(&store, a, &erased));
    assert_eq!(write(&store, a, &subject), Err(ErrorCode::ErasedSubject));
    assert!(reads(&store, b, &kept));
    let later = write(&store, b, &subject).unwrap();
    assert!(reads(&store, b, &later));
}

/// A store of a released version has content of two banks under the shared slot
/// and no key row of a bank. Both banks stay there, a new bank does not, and the
/// erasure of the shared slot covers the two alone.
fn a_released_subject_keeps_the_shared_slot<S: FirstWrites>(open: &dyn Fn() -> S) {
    let store = open();
    let Names { subject, banks } = Names::new();
    let [a, b, c] = &banks;
    store.sql(&on_shared_slot(&[a, b], &subject));
    let old = [a, b].map(|bank| write(&store, bank, &subject).unwrap());
    store.sql(&as_released(&subject));
    assert_eq!(rows(&store, &subject), NO_REFS);

    let new = [a, b, c].map(|bank| write(&store, bank, &subject).unwrap());

    for bank in [a, b] {
        assert_eq!(sealed_under(&store, bank), [subject.as_str()]);
    }
    assert_eq!(sealed_under(&store, c), [own(&store, c, &subject)]);
    assert_eq!(
        rows(&store, &subject),
        [
            format!("{a}={subject}"),
            format!("{b}={subject}"),
            format!("{c}={}", own(&store, c, &subject)),
        ]
    );

    store.erase_subject(&spec(a, &subject, "request")).unwrap();

    for (bank, id) in [(a, &old[0]), (b, &old[1]), (a, &new[0]), (b, &new[1])] {
        assert!(!reads(&store, bank, id), "the shared key is destroyed");
    }
    for bank in [a, b] {
        assert_eq!(write(&store, bank, &subject), Err(ErrorCode::ErasedSubject));
    }
    assert!(reads(&store, c, &new[2]));
    assert!(write(&store, c, &subject).is_ok());
}

/// A bank of a released store holds one record of the subject, of any kind that
/// is sealed under the shared slot. Its next write stays on that slot, so no bank
/// has values of one subject under two keys.
fn any_old_record_keeps_the_shared_slot<S: FirstWrites + EraseStore>(open: &dyn Fn() -> S) {
    let store = open();
    for kind in ["item", "belief", "journal row", "dead letter"] {
        let Names { subject, banks } = Names::new();
        let bank = &banks[0];
        store.sql(&on_shared_slot(&[bank], &subject));
        let (row, letter) = sealed(&store, bank, &unique("m"), &subject);
        match kind {
            "item" => {
                write(&store, bank, &subject).unwrap();
            }
            "belief" => {
                let old = belief(bank, &subject, &unique("belief"));
                store.create_belief(&old, "agent").unwrap();
            }
            "journal row" => {
                store.journal_append(&row).unwrap();
            }
            _ => store.dead_letter_open(&letter).unwrap(),
        }
        store.sql(&as_released(&subject));

        write(&store, bank, &subject).unwrap();

        assert_eq!(
            rows(&store, &subject),
            [format!("{bank}={subject}")],
            "{kind}"
        );
        assert_eq!(sealed_under(&store, bank), [subject.as_str()], "{kind}");
    }
}

/// The shared slot was erased, with its row kept or lost: no bank gets a slot.
fn a_released_erasure_refuses_every_bank<S: FirstWrites>(open: &dyn Fn() -> S) {
    let store = open();
    for row_kept in [true, false] {
        let Names { subject, banks } = Names::new();
        store.sql(&on_shared_slot(&[&banks[0]], &subject));
        write(&store, &banks[0], &subject).unwrap();
        store.sql(&as_released(&subject));
        if row_kept {
            shred_shared_key(&store, &subject);
        } else {
            store.keys().destroy_dek(&subject).unwrap();
            store.sql(&format!(
                "DELETE FROM subject_keys WHERE subject_id = '{subject}'"
            ));
        }
        for bank in &banks {
            let refused = write(&store, bank, &subject);
            assert_eq!(
                refused,
                Err(ErrorCode::ErasedSubject),
                "row kept: {row_kept}"
            );
            let slot = own(&store, bank, &subject);
            assert!(!store.keys().dek_held(&slot).unwrap());
        }
        assert_eq!(rows(&store, &subject), NO_REFS);
    }
}

fn two_first_writers_make_one_slot<S: FirstWrites>(open: &dyn Fn() -> S) {
    let stores = [open(), open()];
    let Names { subject, banks } = Names::new();
    let bank = &banks[0];
    let start = Barrier::new(2);
    let ids: Vec<String> = std::thread::scope(|scope| {
        let writers = stores.each_ref().map(|store| {
            scope.spawn(|| {
                start.wait();
                write(store, bank, &subject).unwrap()
            })
        });
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    });
    let store = &stores[0];
    assert!(ids.iter().all(|id| reads(store, bank, id)));
    let slot = own(store, bank, &subject);
    assert_eq!(rows(store, &subject), [format!("{bank}={slot}")]);
    assert_eq!(sealed_under(store, bank), [slot]);
}

/// A first write that fails after its key exists leaves a key and no row, and
/// the next write of the pair uses that key.
fn the_write_after_a_failed_one_completes_it<S: FirstWrites>(open: &dyn Fn() -> S) {
    let store = open();
    let Names { subject, banks } = Names::new();
    let bank = &banks[0];
    let taken = write(&store, &banks[1], &subject).unwrap();
    let mut failing = semantic(bank, &subject, "taken");
    failing.id = taken;
    let failed = store.create_memory_item(&failing, "agent");
    assert_eq!(failed.unwrap_err().code, ErrorCode::InvalidArgument);
    let slot = own(&store, bank, &subject);
    let row = format!("{bank}={slot}");
    assert!(!rows(&store, &subject).contains(&row));
    let early = store
        .keys()
        .encrypt("field", "row", &slot, b"sealed before the row")
        .unwrap();

    let id = write(&store, bank, &subject).unwrap();

    assert!(reads(&store, bank, &id));
    assert!(rows(&store, &subject).contains(&row));
    let opened = store.keys().decrypt("field", "row", &early).unwrap();
    assert_eq!(opened, b"sealed before the row", "the key is the same one");
}

/// A denial of the shared slot or of the bank refuses a new slot, and so does a
/// journal that cannot be read. A bank that has a slot is not asked about.
fn a_denied_subject_gets_no_slot<S: FirstWrites>(open: &dyn Fn() -> S) {
    use DenialVerdict::{AuthorityUnavailable, Clear, Denied};
    for (shared, of_bank, expected) in [
        (Clear, Clear, None),
        (Denied, Clear, Some(ErrorCode::ErasedSubject)),
        (Clear, Denied, Some(ErrorCode::ErasedSubject)),
        (AuthorityUnavailable, Clear, Some(ErrorCode::ConfigCorrupt)),
        (Clear, AuthorityUnavailable, Some(ErrorCode::ConfigCorrupt)),
    ] {
        let mut store = open();
        let Names { subject, banks } = Names::new();
        let [a, b, _] = &banks;
        write(&store, b, &subject).unwrap();
        store.deny_with(Arc::new(
            move |_, bank| {
                if bank.is_some() { of_bank } else { shared }
            },
        ));

        assert_eq!(write(&store, a, &subject).err(), expected);

        let held = store.keys().dek_held(&own(&store, a, &subject)).unwrap();
        assert_eq!(held, expected.is_none());
        assert_eq!(rows(&store, &subject).len(), if held { 2 } else { 1 });
        assert!(write(&store, b, &subject).is_ok());
    }
}

/// A refusal that comes from the erasure journal says so.
#[test]
fn a_journal_denial_names_the_journal() {
    use crate::Store as _;
    on_sqlite(|open| {
        let mut store = open();
        let Names { subject, banks } = Names::new();
        store.deny_with(Arc::new(|_, _| DenialVerdict::Denied));
        let new = semantic(&banks[0], &subject, "item");
        let refused = store.create_memory_item(&new, "agent").unwrap_err();
        assert_eq!(refused.code, ErrorCode::ErasedSubject);
        let named = refused
            .message
            .contains("the erasure journal of this deployment");
        assert!(named, "{refused}");
    });
}

macro_rules! on_both {
    ($($scenario:ident => $sqlite:ident, $postgres:ident;)*) => {$(
        #[test]
        fn $sqlite() {
            on_sqlite(|open| $scenario(open));
        }

        #[test]
        fn $postgres() {
            on_postgres(|open| $scenario(open));
        }
    )*};
}

on_both! {
    each_bank_gets_a_slot_of_its_own =>
        sqlite_each_bank_gets_a_slot_of_its_own, postgres_each_bank_gets_a_slot_of_its_own;
    an_erasure_in_one_bank_leaves_the_other =>
        sqlite_an_erasure_in_one_bank_leaves_the_other,
        postgres_an_erasure_in_one_bank_leaves_the_other;
    a_released_subject_keeps_the_shared_slot =>
        sqlite_a_released_subject_keeps_the_shared_slot,
        postgres_a_released_subject_keeps_the_shared_slot;
    any_old_record_keeps_the_shared_slot =>
        sqlite_any_old_record_keeps_the_shared_slot,
        postgres_any_old_record_keeps_the_shared_slot;
    a_released_erasure_refuses_every_bank =>
        sqlite_a_released_erasure_refuses_every_bank,
        postgres_a_released_erasure_refuses_every_bank;
    two_first_writers_make_one_slot =>
        sqlite_two_first_writers_make_one_slot, postgres_two_first_writers_make_one_slot;
    the_write_after_a_failed_one_completes_it =>
        sqlite_the_write_after_a_failed_one_completes_it,
        postgres_the_write_after_a_failed_one_completes_it;
    a_denied_subject_gets_no_slot =>
        sqlite_a_denied_subject_gets_no_slot, postgres_a_denied_subject_gets_no_slot;
}
