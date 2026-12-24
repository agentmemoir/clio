// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that a key store copy holds only the
//! slots of a bank that the copied rows record.
//!
//! ## Owns
//! - The slots read from a SQLite copy and from a Postgres store
//! - The slots left out of the key store copy
//!
//! ## Does not own
//! - Taking the copy of the key store (`snapshot_keys_tests`)
//!
//! ## Boundary
//!
//! Changes to which slots a backup leaves out should normally require changes
//! here. Changes to the archive layout should not.
//!
//! Keep this module focused on the slots of one snapshot.

use super::{RecordedSlots, copied_slots_postgres, copied_slots_sqlite};
use crate::bank_slot::subject_bank_slot;
use crate::dek::{DekProvider, LocalDevKms};
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::snapshot_keys::snapshot_key_store_into;
use crate::sqlite::SqliteStore;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::semantic;
use crate::test_unique::{scratch_dir, unique};
use std::sync::Arc;

#[test]
fn a_key_store_copy_leaves_out_the_slots_without_a_row() {
    clio_config::secret_seal::test_key::use_key([7; 32]);
    let dir = scratch_dir("snapshot-slots");
    let [db, keys, staged] = ["clio.db", "keys", "staged"].map(|name| dir.join(name));
    let kms = Arc::new(LocalDevKms::open_persistent(&keys).unwrap());
    let store = SqliteStore::open(&db, Arc::clone(&kms) as Arc<dyn DekProvider>).unwrap();
    store
        .create_memory_item(&semantic("bank", "recorded", "one"), "agent")
        .unwrap();
    let slot = |subject: &str| subject_bank_slot(kms.as_ref(), "bank", subject).unwrap();
    let [recorded, failed, destroyed] = ["recorded", "failed", "destroyed"].map(slot);
    for name in [&failed, &destroyed, "shared"] {
        kms.ensure_dek(name).unwrap();
    }
    kms.destroy_dek(&destroyed).unwrap();
    drop(store);

    let copied = copied_slots_sqlite(&db).unwrap();
    let (_, _, subjects) = snapshot_key_store_into(&keys, &staged, &copied).unwrap();

    assert_eq!(subjects, 2, "the recorded slot and the shared one");
    let copy = LocalDevKms::open_persistent(&staged).unwrap();
    assert!(copy.dek_held(&recorded).unwrap() && copy.dek_held("shared").unwrap());
    assert!(!copy.dek_held(&failed).unwrap() && !copy.dek_destroyed(&destroyed).unwrap());
    assert!(kms.dek_held(&failed).unwrap(), "the live store keeps it");
    assert_eq!(format!("{copied:?}"), "RecordedSlots(1)");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_sqlite_store_of_an_earlier_release_records_no_slot() {
    let dir = scratch_dir("snapshot-slots-released");
    let db = dir.join("clio.db");
    let released = rusqlite::Connection::open(&db).unwrap();
    released
        .execute_batch("CREATE TABLE items (id TEXT)")
        .unwrap();
    drop(released);
    assert_eq!(copied_slots_sqlite(&db).unwrap(), RecordedSlots::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_postgres_store_gives_the_slot_of_each_row() {
    on_postgres(|open| {
        let store = open();
        let (bank, subject) = (unique("bank"), unique("s"));
        store
            .create_memory_item(&semantic(&bank, &subject, "one"), "agent")
            .unwrap();
        let slot = subject_bank_slot(store.kms().as_ref(), &bank, &subject).unwrap();
        let read = |present: bool| {
            store
                .with_client(|client| {
                    let mut tx = client.transaction().am("test begin")?;
                    let schema: String = tx
                        .query_one("SELECT current_schema()::text", &[])
                        .am("test schema")?
                        .get(0);
                    copied_slots_postgres(&mut tx, &schema, |_| present)
                })
                .unwrap()
        };
        assert!(read(true).0.contains(&slot));
        assert_eq!(read(false), RecordedSlots::default());
    });
}
