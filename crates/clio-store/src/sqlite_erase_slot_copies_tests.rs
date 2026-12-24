// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that an erasure blanks sync copies
//! only in the banks its slot covers, and that a push still works after it.
//!
//! ## Owns
//! - The journal rows, dead letters, and push watermarks of an erased bank
//! - A bank whose only trace of the subject is a sync copy
//! - A push, an erasure, and the next push
//! - One SQLite run of each scenario
//!
//! ## Does not own
//! - That no row of an uncovered bank changes (`sqlite_erase_slot_tests`)
//! - The PostgreSQL runs (`postgres_erase::slot`)
//! - Which copies name a subject (`erase_sync_copies_tests`)
//!
//! ## Boundary
//!
//! Changes to which banks lose their sync copies should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use super::sqlite_erase_slot_fixtures::{EraseStore, Open, WATERMARK, fill, fill_copies};
use crate::ERASED_SYNC_PAYLOAD;
use crate::dek::DekProvider;
use crate::erase_test_support::{local_kms, on_shared_slot, spec, unique};
use crate::push_watermark::decode_watermark;
use crate::sqlite::SqliteStore;
use crate::subject_slot::subject_slot_fixtures::{LATER, give_own_key, semantic, shred_own_key};
use crate::sync_store_rows::WM_ENTITY_SEP;
use clio_types::ErrorCode;
use std::sync::Arc;

fn in_memory(kms: Arc<dyn DekProvider>) -> SqliteStore {
    SqliteStore::open_in_memory(kms).unwrap()
}

/// The stored content of every journal row and dead letter of `bank`.
fn copies(store: &impl EraseStore, bank: &str) -> Vec<String> {
    store.strings(
        "SELECT content_sealed FROM sync_mutations WHERE bank_id = $1
         UNION ALL SELECT envelope_json FROM sync_dead_letter WHERE bank_id = $1",
        bank,
    )
}

/// The sync copies follow the slot: a bank with a live slot of its own keeps
/// them when another bank is erased, and loses them with its own erasure. A bank
/// already erased under its own slot is not kept from the shared erasure.
pub(crate) fn copies_of_covered_banks<S: EraseStore>(open: Open<'_, S>) {
    let subject = unique("subject");
    for (from, covered) in [
        ("shared", vec!["other", "shared", "was-own"]),
        ("own", vec!["own"]),
    ] {
        let store = open(local_kms());
        for own in ["own", "was-own"] {
            give_own_key(&store, own, &subject);
        }
        for bank in ["other", "own", "shared", "was-own"] {
            fill_copies(&store, bank, &subject);
        }
        shred_own_key(&store, "was-own", &subject);
        store.sql(&on_shared_slot(&["shared"], &subject));
        store
            .create_memory_item(&semantic(from, &subject, "item"), "agent")
            .unwrap();

        store
            .erase_subject(&spec(from, &subject, "request"))
            .unwrap();

        for bank in ["other", "own", "shared", "was-own"] {
            let blanked = covered.contains(&bank);
            let left = copies(&store, bank);
            assert_eq!(left.len(), 4);
            for copy in left {
                assert_eq!(
                    copy == ERASED_SYNC_PAYLOAD,
                    blanked,
                    "{from} {bank}: {copy}"
                );
            }
            let token = store.cursor_get(bank, WATERMARK).unwrap().unwrap();
            let entity = decode_watermark(bank, &token).unwrap();
            assert_eq!(
                entity == format!("{LATER}{WM_ENTITY_SEP}"),
                blanked,
                "{from} {bank}: {entity}"
            );
        }
    }
}

/// A live key row that names the shared slot is not a slot of the bank's own:
/// the erasure of the shared slot blanks the copies of that bank too.
pub(crate) fn copies_of_a_bank_named_on_the_shared_slot<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    store.sql(&on_shared_slot(&["named", "shared"], &subject));
    fill_copies(&store, "named", &subject);
    store
        .create_memory_item(&semantic("shared", &subject, "item"), "agent")
        .unwrap();

    store
        .erase_subject(&spec("shared", &subject, "request"))
        .unwrap();

    assert_eq!(copies(&store, "named"), [ERASED_SYNC_PAYLOAD; 4]);
}

/// A sync copy makes its own bank a holder of the subject, and no other bank.
pub(crate) fn copy_erasable_from_its_bank<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    give_own_key(&store, "own", &subject);
    fill(&store, "own", &subject);
    fill_copies(&store, "relay", &subject);
    let kept = store.bank_rows("own");

    let elsewhere = store.erase_subject(&spec("empty", &subject, "request-1"));
    assert_eq!(elsewhere.unwrap_err().code, ErrorCode::NotFound);
    assert!(!copies(&store, "relay").contains(&ERASED_SYNC_PAYLOAD.to_owned()));

    store
        .erase_subject(&spec("relay", &subject, "request-2"))
        .unwrap();
    assert!(
        copies(&store, "relay")
            .iter()
            .all(|copy| copy == ERASED_SYNC_PAYLOAD)
    );
    assert_eq!(store.bank_rows("own"), kept);
}

/// The ids of the items the next push of `bank` reads, each of them readable.
fn pushed(store: &impl EraseStore, bank: &str) -> Vec<String> {
    let token = store.cursor_get(bank, WATERMARK).unwrap().unwrap();
    let since = decode_watermark(bank, &token).unwrap();
    let ids: Vec<String> = store
        .feed_items(bank, &since, 50)
        .unwrap()
        .into_iter()
        .map(|row| row.entity_id)
        .collect();
    for id in &ids {
        store.get_memory_item(bank, id).unwrap().expect("readable");
    }
    ids
}

/// An erased item keeps its row, so the push after an erasure must leave it out
/// and still send the other rows of the bank, and a bank that keeps the subject
/// must still send it.
pub(crate) fn push_after_an_erasure<S: EraseStore>(open: Open<'_, S>) {
    let subject = unique("subject");
    for from in ["own", "shared"] {
        let store = open(local_kms());
        give_own_key(&store, "own", &subject);
        for bank in ["own", "shared"] {
            // The watermark names `{bank}-item` at the stamp of the items below,
            // so the feed holds only ids that sort after it.
            fill_copies(&store, bank, &subject);
            for (owner, id) in [(subject.as_str(), "mine"), ("someone-else", "other")] {
                let mut item = semantic(bank, owner, id);
                item.gist = Some(format!("gist {id}"));
                item.updated_at = LATER.into();
                store.create_memory_item(&item, "agent").unwrap();
            }
        }
        let before = ["own", "shared"].map(|bank| pushed(&store, bank));

        store
            .erase_subject(&spec(from, &subject, "request"))
            .unwrap();

        for (bank, before) in ["own", "shared"].into_iter().zip(before) {
            let [mine, other] = ["mine", "other"].map(|id| format!("{bank}-{id}"));
            assert!(before.contains(&mine), "{bank}: {before:?}");
            assert!(before.contains(&other), "{bank}: {before:?}");
            let after = pushed(&store, bank);
            assert_eq!(after.contains(&mine), bank != from, "{from} {bank}");
            assert!(after.contains(&other), "{from} {bank}: {after:?}");
        }
    }
}

#[test]
fn sync_copies_are_blanked_only_in_covered_banks() {
    copies_of_covered_banks(&in_memory);
}

#[test]
fn a_bank_whose_key_row_names_the_shared_slot_loses_its_copies() {
    copies_of_a_bank_named_on_the_shared_slot(&in_memory);
}

#[test]
fn a_sync_copy_is_erasable_from_its_own_bank_only() {
    copy_erasable_from_its_bank(&in_memory);
}

#[test]
fn a_push_after_an_erasure_sends_only_what_its_bank_still_reads() {
    push_after_an_erasure(&in_memory);
}
