// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that a move to another key slot keeps
//! every value of one bank and leaves nothing behind, on both backends.
//!
//! ## Owns
//! - A move of every kind of stored value and sync copy
//! - A sync copy sealed before the move and stored after it
//!
//! ## Does not own
//! - Which bank moves, and when (`pair_slot_store_tests`)
//!
//! ## Boundary
//!
//! Changes to which columns a move seals again should normally require changes
//! here. Changes to the first write of a pair should not.
//!
//! Keep this module focused on the values a move seals again.

use super::COLUMNS;
use crate::ERASED_SYNC_PAYLOAD;
use crate::bank_slot::subject_bank_slot;
use crate::dek::{CiphertextEnvelope, composite_row_id};
use crate::erase_test_support::{on_shared_slot, spec};
use crate::erasure_plan::DeniedSlot;
use crate::pair_slot_store::PairSlotStore;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::sealed_copies::envelope_head;
use crate::sealed_copies::sealed_copies_tests::{append, sealed};
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::{EraseStore, fill};
use crate::subject_slot::subject_slot_fixtures::on_sqlite;
use crate::test_unique::unique;
use std::collections::{BTreeMap, BTreeSet};

/// The slot and the plaintext of one stored value, `None` when its key is gone.
type Value = (String, Option<Vec<u8>>);

/// Every value of `bank` that is sealed for a subject, by column and row.
fn values(store: &impl EraseStore, bank: &str) -> BTreeMap<String, Value> {
    let mut found = BTreeMap::new();
    for column in &COLUMNS {
        let (table, name, id) = (column.table, column.name, column.id());
        let rows = store.strings(
            &format!(
                "SELECT {id} || '|' || {name} FROM {table}
                 WHERE bank_id = $1 AND {name} LIKE '{{%'"
            ),
            bank,
        );
        for row in rows {
            let (id, raw) = row.split_once('|').unwrap();
            let Ok(envelope) = CiphertextEnvelope::from_storage_string(raw) else {
                continue;
            };
            let row_id = if column.is_copy() {
                composite_row_id(&[bank, id])
            } else {
                id.to_owned()
            };
            let plain = store.keys().decrypt(column.field, &row_id, &envelope);
            found.insert(
                format!("{table}.{name} {id}"),
                (envelope.subject_id, plain.ok()),
            );
        }
    }
    found
}

fn a_move_seals_every_value_of_one_bank_again<S: EraseStore + PairSlotStore>(open: &dyn Fn() -> S) {
    let store = open();
    let (a, b, subject) = (unique("a"), unique("b"), unique("s"));
    store.sql(&on_shared_slot(&[&a, &b], &subject));
    for bank in [&a, &b] {
        fill(&store, bank, &subject);
        append(&store, &sealed(&store, bank, &unique("m"), &subject));
    }
    let late = [unique("late"), unique("later")].map(|id| sealed(&store, &a, &id, &subject));
    let before = values(&store, &a);
    for column in &COLUMNS {
        let name = format!("{}.{} ", column.table, column.name);
        assert!(
            before.keys().any(|key| key.starts_with(&name)),
            "the fixture fills {name}"
        );
    }
    let bad: Vec<_> = before
        .iter()
        .filter(|(_, (slot, plain))| *slot != subject || plain.is_none())
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    let other = store.bank_rows(&b);

    store.move_off_shared_slot(&a, &subject).unwrap();
    append(&store, &late[0]);

    let own = subject_bank_slot(store.keys(), &a, &subject).unwrap();
    let after = values(&store, &a);
    for (key, (_, plain)) in &before {
        assert_eq!(after[key], (own.clone(), plain.clone()), "{key}");
    }
    assert_eq!(
        after.len(),
        before.len() + 2,
        "the late copy is there twice"
    );
    assert!(
        after
            .values()
            .all(|(slot, plain)| *slot == own && plain.is_some())
    );
    assert_eq!(store.bank_rows(&b), other);

    let banks = [a.clone()];
    let mut erase = spec(&a, &subject, "request");
    erase.slot = Some(DeniedSlot {
        slot: &own,
        value_banks: &banks,
    });
    erase.banks = Some(&banks);
    store.erase_subject(&erase).unwrap();
    append(&store, &late[1]);

    let erased = values(&store, &a);
    assert!(
        erased
            .values()
            .all(|(slot, plain)| *slot == own && plain.is_none())
    );
    let blanked = store.strings(
        "SELECT content_sealed FROM sync_mutations WHERE sync_mutation_id = $1",
        &late[1].0.sync_mutation_id,
    );
    assert_eq!(blanked, [ERASED_SYNC_PAYLOAD]);
    assert!(
        values(&store, &b)
            .values()
            .all(|(_, plain)| plain.is_some())
    );
}

/// The erasure, the move, and the restore check find sealed content through
/// [`COLUMNS`]. The fixture runs every write that seals content for a subject, so
/// no other column of the store holds such a value, and no other column is named as
/// one. `schema` reads each column of each table as `table.column`.
fn every_column_sealed_for_a_subject_is_listed(store: &impl EraseStore, schema: &str) {
    let listed: BTreeSet<_> = COLUMNS
        .iter()
        .map(|column| format!("{}.{}", column.table, column.name))
        .collect();
    let (bank, subject) = (unique("b"), unique("s"));
    store.sql(&on_shared_slot(&[&bank], &subject));
    fill(store, &bank, &subject);
    append(store, &sealed(store, &bank, &unique("m"), &subject));
    let sealed_value = format!("{}%", envelope_head(&subject));
    let mut holding = BTreeSet::new();
    let mut named = BTreeSet::new();
    for name in store.strings(schema, "table") {
        let (table, column) = name.split_once('.').unwrap();
        let found = store.strings(
            &format!(
                "SELECT CAST(\"{column}\" AS TEXT) FROM \"{table}\"
                 WHERE CAST(\"{column}\" AS TEXT) LIKE $1 LIMIT 1"
            ),
            &sealed_value,
        );
        // A persona value is sealed for its bank.
        if ["cipher", "sealed", "envelope"]
            .iter()
            .any(|part| column.contains(part))
            && !table.starts_with("persona_")
        {
            named.insert(name.clone());
        }
        if !found.is_empty() {
            holding.insert(name);
        }
    }
    assert_eq!(holding, listed, "the columns that hold a sealed value");
    assert_eq!(named, listed, "the columns named as sealed");
}

#[test]
fn sqlite_every_column_sealed_for_a_subject_is_listed() {
    let schema = "SELECT m.name || '.' || c.name
        FROM sqlite_master m, pragma_table_info(m.name) c WHERE m.type = $1";
    on_sqlite(|open| every_column_sealed_for_a_subject_is_listed(&open(), schema));
}

#[test]
fn postgres_every_column_sealed_for_a_subject_is_listed() {
    let schema = "SELECT c.table_name || '.' || c.column_name
        FROM information_schema.columns c
        JOIN information_schema.tables t USING (table_schema, table_name)
        WHERE c.table_schema = current_schema() AND t.table_type = 'BASE ' || upper($1)";
    on_postgres(|open| every_column_sealed_for_a_subject_is_listed(&open(), schema));
}

#[test]
fn sqlite_a_move_seals_every_value_of_one_bank_again() {
    on_sqlite(|open| a_move_seals_every_value_of_one_bank_again(open));
}

#[test]
fn postgres_a_move_seals_every_value_of_one_bank_again() {
    on_postgres(|open| a_move_seals_every_value_of_one_bank_again(open));
}
