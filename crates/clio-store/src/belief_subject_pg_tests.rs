// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres test of the generated belief
//! subject move: a belief v0.2.3 stored without `subject_id` moves at open to
//! the subject `belief:<belief id>`, which holds no proposition text, reads back whole, stays
//! erasable, and a second open changes nothing.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::belief_subject::belief_subject_slot_tests::generated;
use crate::compliance_store::ComplianceStore;
use crate::dek::{CiphertextEnvelope, DekProvider, LocalDevKms};
use crate::erase_test_support::spec;
use crate::journal_seal::BATCH;
use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, open_behind, statements_of,
};
use crate::test_unique::unique;
use clio_types::proposition_key;
use std::sync::Arc;

fn open(kms: &Arc<dyn DekProvider>) -> PostgresStore {
    let url = crate::db_url::postgres_url_from_env();
    PostgresStore::open(url.as_str(), Arc::clone(kms)).unwrap()
}

fn stored(store: &PostgresStore, id: &str) -> (String, String, String) {
    let row = store
        .with_client(|c| {
            c.query_one(
                "SELECT subject_id, proposition_key, proposition_ciphertext \
                 FROM beliefs WHERE id = $1",
                &[&id],
            )
            .am("read belief")
        })
        .unwrap();
    (row.get(0), row.get(1), row.get(2))
}

fn has_key_row(store: &PostgresStore, subject: &str) -> bool {
    store
        .with_client(|c| {
            c.query_one(
                "SELECT COUNT(*)::bigint FROM subject_keys WHERE subject_id = $1",
                &[&subject],
            )
            .am("read key rows")
        })
        .unwrap()
        .get::<_, i64>(0)
        == 1
}

#[test]
fn postgres_a_belief_stored_without_a_subject_moves_to_a_keyed_subject_at_open() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new());
    let dyn_kms = Arc::clone(&kms) as Arc<dyn DekProvider>;
    let bank = unique("pg-bank-gen");
    let mut belief = mk_belief(&unique("pg-bel-gen"), &bank, "");
    // The v0.2.3 form: subject `belief:<proposition as written>`, sealed
    // under that subject's key, and the normalized text as identity key.
    belief.proposition = format!("{} {}", belief.proposition, unique("n"));
    belief.subject_id = format!("belief:{}", belief.proposition);
    belief.context = Some("said over lunch".into());
    {
        let store = open(&dyn_kms);
        store.create_belief(&belief, "agent").unwrap();
        let text = proposition_key(&belief.proposition);
        store
            .with_client(|c| {
                c.execute(
                    "UPDATE beliefs SET proposition_key = $1 WHERE id = $2",
                    &[&text, &belief.id],
                )
                .am("write the v0.2.3 form")
            })
            .unwrap();
    }

    let store = open(&dyn_kms);
    let (subject, key, cipher) = stored(&store, &belief.id);
    assert_eq!(subject, format!("belief:{}", belief.id));
    assert!(key.starts_with("K1:"), "{key}");
    let envelope = CiphertextEnvelope::from_storage_string(&cipher).unwrap();
    assert_eq!(envelope.subject_id, subject);
    assert!(has_key_row(&store, &subject));
    assert!(
        !has_key_row(&store, &belief.subject_id),
        "no row holds the text"
    );
    let read = store.get_belief(&bank, &belief.id).unwrap().unwrap();
    assert_eq!(read.proposition, belief.proposition);
    assert_eq!(read.context.as_deref(), Some("said over lunch"));
    drop(store);

    let store = open(&dyn_kms);
    assert_eq!(
        stored(&store, &belief.id),
        (subject.clone(), key, cipher),
        "a second open changes nothing"
    );
    store
        .erase_subject(&spec(&bank, &subject, &unique("pg-req")))
        .unwrap();
    assert!(kms.dek_destroyed(&subject).unwrap());
    assert!(!matches!(store.get_belief(&bank, &belief.id), Ok(Some(_))));
}

/// Every subject lock takes room in a table of fixed size, so the move takes a
/// transaction for each group of beliefs.
#[test]
fn postgres_open_moves_generated_beliefs_in_groups() {
    let _guard = crate::lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let bank = unique("pg-bank-gen-groups");
    // Two locks for each: more than a server with `max_locks_per_transaction =
    // 10` and `max_connections = 20` has room for, and a last group not full.
    let beliefs: Vec<_> = (0..=6 * BATCH).map(|_| generated(&bank)).collect();
    let store = open(&kms);
    for belief in &beliefs {
        store.create_belief(belief, "agent").unwrap();
    }
    drop(store);
    // A group locks in byte order, and a text subject sorts after a keyed one.
    let last = beliefs.iter().map(|b| &b.subject_id).max().unwrap();

    let (_store, locks) = open_behind(last, &kms);
    assert!(locks <= i64::try_from(2 * BATCH).unwrap(), "{locks} locks");
    let left: i64 = connect()
        .query_one(
            "SELECT COUNT(*) FROM beliefs \
             WHERE bank_id = $1 AND subject_id <> 'belief:' || id",
            &[&bank],
        )
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "every belief moved");
}

/// The move locks and reads the key rows of a group once. Only the write of the
/// new key row locks and reads again, once for each belief.
#[test]
fn postgres_a_group_of_beliefs_reads_its_key_rows_once() {
    let _guard = crate::lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let bank = unique("pg-bank-gen-once");
    let store = open(&kms);
    for _ in 0..BATCH {
        store.create_belief(&generated(&bank), "agent").unwrap();
    }
    let statements = statements_of(|client| {
        let moved = super::move_generated_subjects_postgres(client, kms.as_ref()).unwrap();
        assert_eq!(moved, BATCH);
    });
    let count = |text: &str| statements.iter().filter(|s| s.contains(text)).count();
    let groups = count("COMMIT");
    let locks = count("pg_advisory_xact_lock");
    assert!(
        (BATCH + 1..=BATCH + groups).contains(&locks),
        "{locks} locks: {statements:?}"
    );
    let reads = count("FOR UPDATE");
    assert!(
        (BATCH + 2..=BATCH + 2 * groups).contains(&reads),
        "{reads} reads: {statements:?}"
    );
}

/// The subjects erased before the move are locked too, in groups of their own.
#[test]
fn postgres_open_drops_erased_generated_subjects_in_groups() {
    let _guard = crate::lock_pg_test();
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    drop(open(&kms));
    let prefix = unique("belief:erased");
    let subjects: Vec<String> = (0..12 * BATCH).map(|n| format!("{prefix}-{n}")).collect();
    for subject in &subjects {
        kms.destroy_dek(subject).unwrap();
    }
    let mut client = connect();
    client
        .execute(
            "INSERT INTO subject_keys \
             (subject_id, dek_ref, status, shredded_at, created_at) \
             SELECT s, '', 'shredded', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z' \
             FROM unnest($1::text[]) AS s",
            &[&subjects],
        )
        .unwrap();

    let (_store, locks) = open_behind(subjects.iter().max().unwrap(), &kms);
    assert!(locks <= i64::try_from(BATCH).unwrap(), "{locks} locks");
    let left: i64 = client
        .query_one(
            "SELECT COUNT(*) FROM subject_keys WHERE subject_id = ANY($1)",
            &[&subjects],
        )
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "every erased row dropped");
}
