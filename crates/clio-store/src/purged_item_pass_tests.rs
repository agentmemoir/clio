// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving what the first open of a database written by
//! an earlier release clears, on SQLite and Postgres.
//!
//! ## Owns
//! - The records and copies of a purged item, in the shape an earlier release stores them
//! - The mark of an owner that the payload of a copy can complete
//! - That the pass runs once, and again after a stop or a restore
//!
//! ## Does not own
//! - The notes, watermarks, and emptied journal rows (`purged_item_pass_notes_tests`)
//! - What an erasure clears (`sqlite_erase_records_derived_tests`, `late_copy_items_tests`)
//! - Completing a marked owner (the sync crate)
//!
//! ## Boundary
//!
//! A new table or copy the first open clears should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::bank_slot::subject_bank_slot;
use crate::compliance_store::ComplianceStore;
use crate::conflict_id_fixtures::contest;
use crate::copy_owner::{CopyOwner, CopySet};
use crate::copy_owner_fixtures::{dead_letter, journal, journal_blanked, letter_blanked, owned_by};
use crate::dek::composite_row_id;
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::{link_hub, local_kms, seed_hub, spec};
use crate::journal_seal::JOURNAL_FIELD;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, on_sqlite};
use crate::test_unique::unique;
use serde_json::{Value, json};
use std::sync::Arc;

/// What a database of an earlier release has for the setting of the pass.
pub(super) const NO_SETTING: &str =
    "DELETE FROM schema_settings WHERE key = 'purged_items_cleared'";
/// What a pass that stopped leaves.
const STOPPED: &str = "UPDATE schema_settings SET value = 'pending'
    WHERE key = 'purged_items_cleared'";

/// A bank whose erasure purged the item `derived` of the subject `kept`.
struct Scene {
    bank: String,
    kept: String,
    derived: String,
    live: String,
}

impl Scene {
    fn seed(store: &(impl SlotStore + ComplianceStore)) -> Self {
        let [bank, erased, kept] = ["bank", "erased", "kept"].map(unique);
        let source = seed_hub(store, &bank, &erased);
        let derived = seed_hub(store, &bank, &kept);
        link_hub(store, &bank, &derived, &source);
        let live = seed_hub(store, &bank, &kept);
        let outcome = store
            .erase_subject(&spec(&bank, &erased, &unique("request")))
            .unwrap();
        assert_eq!(outcome.derived_items_purged, 1);
        Self {
            bank,
            kept,
            derived,
            live,
        }
    }

    /// Add a task and a failure record of each item, each in a conflict. Returns the id
    /// the records of the live item share.
    fn add_records(&self, store: &impl SlotStore) -> String {
        let Self { bank, kept, .. } = self;
        let ids = ["purged-record", "live-record"].map(unique);
        for (item, id) in [&self.derived, &self.live].into_iter().zip(&ids) {
            store.sql(&format!(
                "INSERT INTO task_records (id, bank_id, item_id, task_id, subject_id, version,
                   status, definition_cipher, steps_cipher, admission_score, created_at)
                 VALUES ('{id}', '{bank}', '{item}', '{id}', '{kept}', 1, 'open', 'c', 'c', 0.5,
                   't0')"
            ));
            store.sql(&format!(
                "INSERT INTO failure_records (id, bank_id, item_id, task_id, subject_id, attempt_n,
                   what_failed_cipher, lesson_cipher, lesson_tokens, admission_score,
                   epistemic_kind, created_at)
                 VALUES ('{id}', '{bank}', '{item}', '{id}', '{kept}', 1, 'c', 'c', 1, 0.5,
                   'belief', 't0')"
            ));
            contest(store, bank, "task", id);
            contest(store, bank, "failure", id);
        }
        let [_, live] = ids;
        live
    }

    /// The record ids the conflicts of the bank name.
    fn contested(&self, store: &impl SlotStore) -> Vec<String> {
        let query = "SELECT entity_id || '|' || winner_mutation_id FROM sync_conflicts
             WHERE bank_id = $1";
        let mut ids = store.strings(query, &self.bank);
        ids.sort_unstable();
        ids
    }

    /// The items that have a task record, and those that have a failure record.
    fn recorded(&self, store: &impl SlotStore) -> [Vec<String>; 2] {
        ["task_records", "failure_records"].map(|table| {
            let query = format!("SELECT item_id FROM {table} WHERE bank_id = $1");
            let mut items = store.strings(&query, &self.bank);
            items.sort_unstable();
            items
        })
    }

    /// The owner an earlier release recorded: the item the change is named after.
    fn owner(&self) -> CopyOwner {
        CopyOwner {
            items: vec![self.live.clone()],
            ..owned_by(&self.kept)
        }
    }

    /// Store the change `id` with `payload` in both tables: a journal row this server
    /// sealed, and a readable dead letter. Neither owner names an item of the payload.
    fn add_copy(&self, store: &impl SlotStore, id: &str, kind: &str, payload: &Value) {
        let mut row = journal(&self.bank, id, kind, Some(self.owner()));
        let slot = subject_bank_slot(store.keys(), &self.bank, &self.kept).unwrap();
        let row_id = composite_row_id(&[&self.bank, &row.sync_mutation_id]);
        let sealed = store
            .keys()
            .encrypt(
                JOURNAL_FIELD,
                &row_id,
                &slot,
                payload.to_string().as_bytes(),
            )
            .unwrap();
        row.content_sealed = Some(sealed.to_storage_string());
        row.client_encrypted = false;
        store.journal_append(&row).unwrap();
        self.add_letter(store, id, kind, &|envelope| {
            envelope["content"] = json!({"mode": "plain", "data": payload});
            envelope.to_string()
        });
    }

    /// Store a dead letter whose envelope `change` gives, after the check of the write.
    fn add_letter(
        &self,
        store: &impl SlotStore,
        id: &str,
        kind: &str,
        change: &dyn Fn(&mut Value) -> String,
    ) {
        let letter = dead_letter(&self.bank, id, kind, Some(self.owner()));
        store.dead_letter_open(&letter).unwrap();
        let mut envelope = serde_json::from_str(&letter.envelope_json).unwrap();
        store.sql(&format!(
            "UPDATE sync_dead_letter SET envelope_json = '{}' WHERE sync_mutation_id = '{}'",
            change(&mut envelope),
            letter.sync_mutation_id
        ));
    }

    /// The copies of each table that a pass with the sync key still reads.
    fn incomplete(&self, store: &impl SlotStore) -> [Vec<String>; 2] {
        let from = (self.bank.as_str(), "");
        let name = |id: String| id.replacen(&format!("{}-", self.bank), "", 1);
        [
            store
                .journal_copies(CopySet::NoOwner, from, 50, true)
                .unwrap()
                .into_iter()
                .filter(|row| row.bank_id == self.bank)
                .map(|row| name(row.sync_mutation_id))
                .collect(),
            store
                .dead_letter_copies(CopySet::NoOwner, from, 50)
                .unwrap()
                .into_iter()
                .filter(|row| row.bank_id == self.bank)
                .map(|row| name(row.sync_mutation_id))
                .collect(),
        ]
    }
}

/// The first open deletes the records of the purged item and blanks each copy whose
/// payload names it. What names another item stays. A copy only the sync key opens is
/// marked for the pass that has the key.
fn the_first_open_clears_what_names_a_purged_item<S: SlotStore + ComplianceStore>(
    open: &dyn Fn() -> S,
    earlier: &str,
) {
    let store = open();
    let scene = Scene::seed(&store);
    let (derived, live) = (&scene.derived, &scene.live);
    let live_record = scene.add_records(&store);
    let contested = scene.contested(&store);
    let both = scene.recorded(&store);
    assert_eq!(both.each_ref().map(Vec::len), [2, 2]);
    let cases = [
        ("item", "item", json!({"id": derived}), true),
        ("task", "task", json!({"item": {"id": derived}}), true),
        (
            "failure",
            "failure",
            json!({"failure": {"item_id": derived}}),
            true,
        ),
        (
            "link",
            "assoc_edge",
            json!({"source_id": live, "target_id": derived}),
            true,
        ),
        (
            "live",
            "task",
            json!({"item": {"id": live, "subject_id": scene.kept}}),
            false,
        ),
    ];
    for (id, kind, payload, _) in &cases {
        scene.add_copy(&store, id, kind, payload);
    }
    // A dead letter that holds the whole journal row of its change.
    scene.add_copy(&store, "whole", "item", &json!({"id": derived}));
    store.sql(&format!(
        "UPDATE sync_dead_letter SET envelope_json = (SELECT content_sealed FROM sync_mutations m
           WHERE m.sync_mutation_id = sync_dead_letter.sync_mutation_id)
         WHERE sync_mutation_id = '{}-whole'",
        scene.bank
    ));
    // Copies that only the sync key opens.
    for kind in ["belief", "item", "triple"] {
        let id = format!("sealed-{kind}");
        let row = journal(&scene.bank, &id, kind, Some(scene.owner()));
        store.journal_append(&row).unwrap();
        scene.add_letter(&store, &id, kind, &|envelope| envelope.to_string());
    }
    let blanked = |store: &S, id: &str| {
        [
            journal_blanked(store, &scene.bank, id),
            letter_blanked(store, &scene.bank, id),
        ]
    };
    drop(store);

    let store = open();
    assert_eq!(scene.recorded(&store), both, "the pass ran before");
    assert_eq!(scene.contested(&store), contested, "the pass ran before");
    for (id, ..) in &cases {
        assert_eq!(blanked(&store, id), [false; 2], "{id}: the pass ran before");
    }
    assert_eq!(scene.incomplete(&store), [vec![""; 0], vec![]]);
    store.sql(earlier);
    drop(store);

    let store = open();
    assert_eq!(scene.recorded(&store), [[live.as_str()], [live.as_str()]]);
    let kept = format!("{live_record}|local:{live_record}");
    let blank = "[erased]|local:[erased]";
    assert_eq!(scene.contested(&store), [blank, blank, &kept, &kept]);
    for (id, _, _, gone) in &cases {
        assert_eq!(blanked(&store, id), [*gone; 2], "{id}");
    }
    assert_eq!(blanked(&store, "whole"), [true; 2]);
    assert_eq!(
        scene.incomplete(&store),
        [
            vec!["live", "sealed-item", "sealed-triple"],
            vec!["live", "sealed-belief", "sealed-item", "sealed-triple"],
        ]
    );
    let setting = "SELECT value FROM schema_settings WHERE key = $1";
    assert_eq!(store.strings(setting, super::COMPLETED), ["done"]);
}

#[test]
fn sqlite_the_first_open_clears_what_names_a_purged_item() {
    on_sqlite(|open| the_first_open_clears_what_names_a_purged_item(open, NO_SETTING));
}

/// The Postgres pass commits in steps, so it can stop between two of them.
#[test]
fn postgres_the_first_open_clears_what_names_a_purged_item() {
    let _guard = crate::pg_lock::lock_pg_test();
    for earlier in [NO_SETTING, STOPPED] {
        let schema = ScopedSchema::new(&base_url());
        let kms = local_kms();
        let open = || PostgresStore::open(schema.url(), Arc::clone(&kms)).unwrap();
        the_first_open_clears_what_names_a_purged_item(&open, earlier);
    }
}
