// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite tests of the generated belief
//! subject move: a belief v0.2.3 stored without `subject_id` moves at open to
//! the subject `belief:<belief id>`, which holds no proposition text, reads back whole, stays
//! erasable, a second open changes nothing, and a real `belief:` subject
//! stays as it is.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::spec;
use crate::sqlite::SqliteStore;
use crate::sync_store::SyncStore;
use crate::test_unique::{scratch_dir, unique};
use clio_types::{BeliefObject, proposition_key};
use std::sync::Arc;

/// `(subject_id, proposition_key, proposition_ciphertext)` of one belief.
fn stored(store: &SqliteStore, id: &str) -> (String, String, String) {
    store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT subject_id, proposition_key, proposition_ciphertext \
                     FROM beliefs WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap())
        })
        .unwrap()
}

/// Every `subject_keys` id.
fn key_rows(store: &SqliteStore) -> Vec<String> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT subject_id FROM subject_keys").unwrap();
            Ok(stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap())
        })
        .unwrap()
}

/// A belief the way v0.2.3 stored one written without `subject_id`: under
/// the subject `belief:<proposition as written>`, sealed under that
/// subject's key, with the normalized text as its identity key.
fn write_as_v0_2_3(store: &SqliteStore, bank: &str) -> BeliefObject {
    let mut belief = mk_belief(&unique("bel-gen"), bank, "");
    belief.subject_id = format!("belief:{}", belief.proposition);
    belief.context = Some("said over lunch".into());
    store.create_belief(&belief, "agent").unwrap();
    store
        .test_execute(&format!(
            "UPDATE beliefs SET proposition_key = '{}' WHERE id = '{}'",
            proposition_key(&belief.proposition),
            belief.id
        ))
        .unwrap();
    belief
}

#[test]
fn a_belief_stored_without_a_subject_moves_to_a_keyed_subject_at_open() {
    let dir = scratch_dir("bel-gen");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-gen");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        write_as_v0_2_3(&store, &bank)
    };

    let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    let (subject, key, cipher) = stored(&store, &belief.id);
    assert_eq!(subject, format!("belief:{}", belief.id));
    assert!(key.starts_with("K1:"), "{key}");
    assert!(!subject.to_lowercase().contains("vegetarian"), "{subject}");
    let envelope = CiphertextEnvelope::from_storage_string(&cipher).unwrap();
    assert_eq!(envelope.subject_id, subject, "sealed under the new subject");
    let keys = key_rows(&store);
    assert!(keys.contains(&subject), "{keys:?}");
    assert!(
        keys.iter()
            .all(|k| !k.to_lowercase().contains("vegetarian")),
        "{keys:?}"
    );
    let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
    assert_eq!(read.proposition, belief.proposition);
    assert_eq!(read.context.as_deref(), Some("said over lunch"));
    assert_eq!(read.subject_id, subject);
    drop(store);

    let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
    assert_eq!(
        stored(&store, &belief.id),
        (subject.clone(), key, cipher),
        "a second open changes nothing"
    );

    store
        .erase_subject(&spec(&bank, &subject, &unique("req")))
        .unwrap();
    assert!(
        kms.dek_destroyed(&subject).unwrap(),
        "the belief's key is gone"
    );
    assert!(
        !matches!(store.get_belief(&bank, &belief.id), Ok(Some(_))),
        "the erased belief does not read back"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_real_belief_prefixed_subject_stays_as_it_is() {
    let dir = scratch_dir("bel-real");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("bank-real");
    let mut belief = mk_belief(&unique("bel-real"), &bank, "belief:someone");
    belief.context = Some("noted".into());
    let before = {
        let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
        store.create_belief(&belief, "agent").unwrap();
        stored(&store, &belief.id)
    };
    let store = SqliteStore::open(&path, kms).unwrap();
    assert_eq!(stored(&store, &belief.id), before);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_whose_key_was_destroyed_stays_as_it_is() {
    let dir = scratch_dir("bel-shred");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-shred");
    let (belief, before) = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_as_v0_2_3(&store, &bank);
        let before = stored(&store, &belief.id);
        (belief, before)
    };
    kms.destroy_dek(&belief.subject_id).unwrap();
    let store = SqliteStore::open(&path, dyn_kms).expect("the store still opens");
    let (subject, _, cipher) = stored(&store, &belief.id);
    assert_eq!(subject, before.0);
    assert_eq!(cipher, before.2);
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_with_a_damaged_context_does_not_refuse_the_open() {
    let dir = scratch_dir("bel-damaged");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let bank = unique("bank-damaged");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&kms)).unwrap();
        let belief = write_as_v0_2_3(&store, &bank);
        store
            .test_execute(&format!(
                "UPDATE beliefs SET context_cipher = 'not an envelope' WHERE id = '{}'",
                belief.id
            ))
            .unwrap();
        belief
    };
    let store = SqliteStore::open(&path, kms).expect("the store still opens");
    let (subject, _, _) = stored(&store, &belief.id);
    assert_eq!(
        subject, belief.subject_id,
        "the damaged belief stays as it is"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_shredded_target_subject_does_not_refuse_the_open() {
    let dir = scratch_dir("bel-target-shred");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-target-shred");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        write_as_v0_2_3(&store, &bank)
    };
    let target = format!("belief:{}", belief.id);
    kms.ensure_dek(&target).unwrap();
    kms.destroy_dek(&target).unwrap();
    let store = SqliteStore::open(&path, dyn_kms).expect("the store still opens");
    let (subject, _, _) = stored(&store, &belief.id);
    assert_eq!(subject, belief.subject_id, "the belief stays where it is");
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_erased_before_the_move_leaves_no_text_key_row_and_stays_erased() {
    let dir = scratch_dir("bel-erased");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-erased");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_as_v0_2_3(&store, &bank);
        assert_eq!(
            store.restored_subject(&belief).unwrap(),
            format!("belief:{}", belief.id)
        );
        store
            .erase_subject(&spec(&bank, &belief.subject_id, &unique("req")))
            .unwrap();
        assert!(key_rows(&store).contains(&belief.subject_id));
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert!(!key_rows(&store).contains(&belief.subject_id));
    assert!(store.subject_is_shredded(&belief.subject_id).unwrap());
    // A replayed copy keeps the erased name, so the write is refused.
    assert_eq!(store.restored_subject(&belief).unwrap(), belief.subject_id);
    assert!(store.create_belief(&belief, "agent").is_err());
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_belief_an_earlier_erasure_left_behind_is_purged_at_open() {
    let dir = scratch_dir("bel-left");
    let path = dir.join("clio.db");
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("bank-left");
    let belief = {
        let store = SqliteStore::open(&path, Arc::clone(&dyn_kms)).unwrap();
        let belief = write_as_v0_2_3(&store, &bank);
        // v0.2.3 destroyed the key, marked the key row and kept the belief.
        kms.destroy_dek(&belief.subject_id).unwrap();
        store
            .test_execute(&format!(
                "UPDATE subject_keys SET shredded_at = '2026-01-01T00:00:00Z' \
                 WHERE subject_id = '{}'",
                belief.subject_id
            ))
            .unwrap();
        belief
    };

    let store = SqliteStore::open(&path, dyn_kms).unwrap();
    assert_eq!(store.list_beliefs(&bank).unwrap().len(), 0);
    assert!(!key_rows(&store).contains(&belief.subject_id));
    drop(store);
    let file = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
    assert!(
        !file.contains(&belief.proposition),
        "no byte of the file holds the text"
    );
    let _ = std::fs::remove_dir_all(dir);
}
