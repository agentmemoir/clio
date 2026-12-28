// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing a sync copy that names an item an erasure
//! of another subject purges between the writer's own check and the write.
//!
//! ## Owns
//! - The copies of a purged item, by how they name it, on both backends
//! - A recorded owner that names a purged item
//! - On Postgres, both orders of such a write and an erasure in flight
//!
//! ## Does not own
//! - Copies that name an erased subject (`late_copy_tests`)
//!
//! ## Boundary
//!
//! Changes to which items decide over a copy should normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::copy_owner::{CopyOwner, CopyTable, OwnedCopy};
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{link_hub, seed_hub, spec};
use crate::late_copy::late_copy_tests::writer_of;
use crate::late_copy::{LateCopy, lock_copies};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::after_waiting;
use crate::store::Store;
use crate::sync_store::{SyncDeadLetterRow, SyncJournalRow, SyncStore};
use crate::test_unique::unique;

/// A bank with an item of the subject `kept` that is built from an item of the subject
/// `erased`, and another item of `kept` that is not.
struct Scene {
    bank: String,
    erased: String,
    kept: String,
    derived: String,
    live: String,
}

impl Scene {
    fn seed(store: &dyn Store) -> Self {
        let [bank, erased, kept] = ["bank", "erased", "kept"].map(unique);
        let source = seed_hub(store, &bank, &erased);
        let derived = seed_hub(store, &bank, &kept);
        link_hub(store, &bank, &derived, &source);
        let live = seed_hub(store, &bank, &kept);
        Self {
            bank,
            erased,
            kept,
            derived,
            live,
        }
    }

    fn erase(&self, store: &impl ComplianceStore) {
        let outcome = store
            .erase_subject(&spec(&self.bank, &self.erased, &unique("request")))
            .unwrap();
        assert_eq!(outcome.derived_items_purged, 1);
    }

    fn owner(&self, item: &str) -> CopyOwner {
        CopyOwner {
            items: vec![item.to_owned()],
            ..owned_by(&self.kept)
        }
    }

    /// The rows `id` of a change that names `item`: by its owner, or as an item change
    /// this server did not open.
    fn rows(&self, id: &str, item: &str, by_owner: bool) -> (SyncJournalRow, SyncDeadLetterRow) {
        if by_owner {
            let owner = Some(self.owner(item));
            return (
                journal(&self.bank, id, "task", owner.clone()),
                dead_letter(&self.bank, id, "task", owner),
            );
        }
        let mut row = journal(&self.bank, id, "item", None);
        item.clone_into(&mut row.entity_id);
        let mut letter = dead_letter(&self.bank, id, "item", None);
        letter.envelope_json = letter.envelope_json.replace(&format!("entity-{id}"), item);
        (row, letter)
    }
}

/// The rows are ready before the erasure and stored after it, as when the erasure
/// commits between the check of a sync and its write.
fn a_copy_of_an_item_purged_meanwhile_keeps_no_content(
    store: &(impl Store + SyncStore + ComplianceStore),
) {
    let bank = Scene::seed(store);
    let cases = [
        ("owned", &bank.derived, true, true),
        ("sealed", &bank.derived, false, true),
        ("owned live", &bank.live, true, false),
        ("sealed live", &bank.live, false, false),
    ];
    let ready = cases.map(|(id, item, owned, _)| bank.rows(id, item, owned));
    // A change of the bank that another one refused and keeps.
    let elsewhere = unique("elsewhere");
    let mut moved = dead_letter(&elsewhere, "moved", "task", Some(bank.owner(&bank.derived)));
    let mut envelope: serde_json::Value = serde_json::from_str(&moved.envelope_json).unwrap();
    envelope["bank"] = bank.bank.as_str().into();
    moved.envelope_json = envelope.to_string();

    bank.erase(store);
    for (row, letter) in &ready {
        store.journal_append(row).unwrap();
        store.dead_letter_open(letter).unwrap();
    }
    store.dead_letter_open(&moved).unwrap();

    for (id, _, _, blanked) in cases {
        assert_eq!(journal_blanked(store, &bank.bank, id), blanked, "row {id}");
        assert_eq!(
            letter_blanked(store, &bank.bank, id),
            blanked,
            "letter {id}"
        );
    }
    assert!(letter_blanked(store, &elsewhere, "moved"));
}

/// A stored copy whose owner a later pass finds is blanked when the owner names an item
/// that was purged meanwhile.
fn a_recorded_owner_with_a_purged_item_blanks_the_copy(
    store: &(impl Store + SyncStore + ComplianceStore),
) {
    let bank = Scene::seed(store);
    bank.erase(store);
    for (id, item, blanked) in [("purged", &bank.derived, true), ("live", &bank.live, false)] {
        store
            .journal_append(&journal(&bank.bank, id, "task", None))
            .unwrap();
        store
            .dead_letter_open(&dead_letter(&bank.bank, id, "task", None))
            .unwrap();
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            let found =
                OwnedCopy::new(&bank.bank, &format!("{}-{id}", bank.bank), bank.owner(item));
            store.record_copy_owners(table, &[found]).unwrap();
        }
        assert_eq!(journal_blanked(store, &bank.bank, id), blanked, "row {id}");
        assert_eq!(
            letter_blanked(store, &bank.bank, id),
            blanked,
            "letter {id}"
        );
    }
}

#[test]
fn sqlite_a_copy_of_an_item_purged_meanwhile_keeps_no_content() {
    let kms = crate::erase_test_support::local_kms();
    let store = crate::sqlite::SqliteStore::open_in_memory(kms).unwrap();
    a_copy_of_an_item_purged_meanwhile_keeps_no_content(&store);
    a_recorded_owner_with_a_purged_item_blanks_the_copy(&store);
}

#[test]
fn postgres_a_copy_of_an_item_purged_meanwhile_keeps_no_content() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    a_copy_of_an_item_purged_meanwhile_keeps_no_content(&store);
    a_recorded_owner_with_a_purged_item_blanks_the_copy(&store);
}

/// The write of a copy waits for a purge in flight of the item it names, so it finds
/// the item without content.
#[test]
fn postgres_a_copy_waits_for_the_purge_of_its_item() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    for id in ["row", "letter"] {
        let bank = Scene::seed(&store);
        let (row, letter) = bank.rows(id, &bank.derived, true);
        let mut other = writer_of(&schema);
        let mut tx = other.transaction().unwrap();
        tx.execute(
            "UPDATE items SET content_ciphertext = NULL WHERE id = $1",
            &[&bank.derived],
        )
        .unwrap();
        after_waiting(tx, || {
            if id == "row" {
                store.journal_append(&row).map(|_| ())
            } else {
                store.dead_letter_open(&letter)
            }
        })
        .unwrap();
        let blanked = if id == "row" {
            journal_blanked(&store, &bank.bank, id)
        } else {
            letter_blanked(&store, &bank.bank, id)
        };
        assert!(blanked, "{id}");
    }
}

/// An erasure waits for the write in flight of a copy that names an item it purges, so
/// its own purge finds the copy.
#[test]
fn postgres_the_purge_of_an_item_waits_for_its_copy() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let bank = Scene::seed(&store);
    let (_, letter) = bank.rows("in-flight", &bank.derived, true);
    let owner = serde_json::to_string(&letter.copy_owner).unwrap();
    let mut other = writer_of(&schema);
    let mut tx = other.transaction().unwrap();
    let late = LateCopy::letter(&letter, false, store.kms().as_ref()).unwrap();
    lock_copies(&mut tx, &[late]).unwrap();
    tx.execute(
        "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail,
           envelope_json, status, first_seen, copy_owner)
         VALUES ($1, $2, 'malformed', 'detail', $3, 'open', $4, $5)",
        &[
            &letter.sync_mutation_id,
            &letter.bank_id,
            &letter.envelope_json,
            &letter.first_seen,
            &owner,
        ],
    )
    .unwrap();

    after_waiting(tx, || bank.erase(&store));

    assert!(letter_blanked(&store, &bank.bank, "in-flight"));
}
