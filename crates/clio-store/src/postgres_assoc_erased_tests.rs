// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres association-edge write guard: an edge whose
//! endpoint belongs to an erased subject is refused.
//!
//! ## Owns
//! - Coverage for the erased-endpoint refusal in `put_assoc_edge_tx`
//! - The order of the endpoint subjects it locks
//! - The report of an endpoint item that stores no subject
//!
//! ## Does not own
//! - The other edge behaviors (`postgres_assoc_edge_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::{BatchStore, BatchWrite};
use crate::dek::{DekProvider, LocalDevKms};
use crate::erase_test_support::unique;
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of,
};
use crate::store::Store;
use clio_types::{EpistemicKind, ErrorCode, ItemKind, MemoryItem, SemanticCategory};
use std::sync::Arc;

fn item(id: &str, bank: &str, subject: &str) -> MemoryItem {
    MemoryItem {
        id: id.into(),
        bank_id: bank.into(),
        subject_id: subject.into(),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::ToolConfig),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: Some(0.8),
        admission_score: Some(0.0),
        source_ref: Some("turn_9".into()),
        context: None,
        snapshot: Some(serde_json::json!({"id": id})),
        gist: Some("fixture item".into()),
        valid_from: "t0".into(),
        valid_until: None,
        tx_from: "t0".into(),
        tx_until: None,
        created_at: "t0".into(),
        updated_at: "t0".into(),
    }
}

fn edge(id: &str, bank: &str, source: &str, target: &str) -> AssocEdgeRecord {
    AssocEdgeRecord {
        id: id.into(),
        bank_id: bank.into(),
        source_id: source.into(),
        target_id: target.into(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some("mentor".into()),
        weight: 0.5,
        last_updated_at: "t1".into(),
    }
}

/// Erasure keeps an erased subject's item rows as identity lineage, so an
/// edge write that only checks the endpoints exist would put the erased
/// relationship back. An edge with an erased endpoint on either side is
/// refused as the erased subject and nothing is stored; an edge between live
/// endpoints still lands.
fn an_edge_to_an_erased_subject_is_refused(store: &dyn Store, bank: &str, erased: &str) {
    for (id, subject) in [("live-a", "live"), ("live-b", "live"), ("gone", erased)] {
        store
            .create_memory_item(&item(&format!("{bank}-{id}"), bank, subject), "actor")
            .expect("seed an endpoint");
    }
    store
        .upsert_subject_key_ref(bank, erased, "shredded", "shredded")
        .expect("shred the subject");
    let (a, b, gone) = (
        format!("{bank}-live-a"),
        format!("{bank}-live-b"),
        format!("{bank}-gone"),
    );
    for (id, source, target) in [("e-src", &gone, &a), ("e-tgt", &a, &gone)] {
        let err = store
            .put_assoc_edge(&edge(id, bank, source, target))
            .expect_err("an edge to an erased subject is refused");
        assert_eq!(err.code, ErrorCode::ErasedSubject, "{id}: {}", err.message);
        assert!(
            !err.message.contains(erased),
            "the refusal names no subject: {}",
            err.message
        );
        assert!(
            store.get_assoc_edge(bank, id).expect("read").is_none(),
            "{id}"
        );
    }
    store
        .put_assoc_edge(&edge("e-live", bank, &a, &b))
        .expect("an edge between live endpoints lands");
    let err = store
        .reinforce_assoc_edge(bank, &a, &gone, 1_000, 0.5)
        .expect_err("a reinforce with an erased endpoint is refused");
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{}", err.message);
    store
        .reinforce_assoc_edge(bank, &a, &b, 1_000, 0.5)
        .expect("a live pair is reinforced");
}

#[test]
fn postgres_refuses_an_edge_to_an_erased_subject() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let store = match PostgresStore::open(url.as_str(), kms) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("assoc erased endpoint", &err);
            return;
        }
    };
    an_edge_to_an_erased_subject_is_refused(&store, &unique("b-erased-edge"), &unique("s-erased"));
}

/// A batch and a discard take subject locks in byte order, so the edge write
/// reads its endpoint subjects in that order whatever the database collation is.
#[test]
fn postgres_edge_endpoint_subjects_come_in_byte_order() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), kms).expect("open");
    let bank = unique("b-byte-order");
    // A capital letter comes first by byte, not in a language collation.
    let (first, second) = (format!("B-{bank}"), format!("a-{bank}"));
    let ids = [format!("{bank}-x"), format!("{bank}-y")];
    for (id, subject) in ids.iter().zip([&second, &first]) {
        store
            .create_memory_item(&item(id, &bank, subject), "actor")
            .expect("seed an endpoint");
    }
    let mut client = crate::pg_tls::connect(&url).expect("connect");
    let mut tx = client.transaction().expect("begin");
    let subjects = super::endpoint_subjects(&mut tx, &[&ids[0], &ids[1]]).expect("subjects");
    assert_eq!(subjects, [first, second]);
}

/// An erasure locks items in byte order, so the edge write locks its endpoints in
/// that order whatever the database collation is.
#[test]
fn postgres_edge_endpoints_are_locked_in_byte_order() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let store = PostgresStore::open(url.as_str(), kms).expect("open");
    let bank = unique("b-byte-order");
    // A capital letter comes first by byte, not in a language collation.
    let (first, second) = (format!("B-{bank}"), format!("a-{bank}"));
    for id in [&first, &second] {
        store
            .create_memory_item(&item(id, &bank, "live"), "actor")
            .expect("seed an endpoint");
    }
    let put = || store.put_assoc_edge(&edge(&unique("e"), &bank, &second, &first));
    let reinforce = || {
        let edge = store.reinforce_assoc_edge(&bank, &second, &first, 1_000, 0.5);
        edge.map(|_| ())
    };
    let writes: [&(dyn Fn() -> Result<(), clio_types::AmError> + Sync); 2] = [&put, &reinforce];
    for write in writes {
        let mut other = connect();
        let mut tx = other.transaction().expect("begin");
        let holder = session_of(&mut tx);
        let row = "SELECT 1 FROM items WHERE id = $1 FOR UPDATE NOWAIT";
        tx.execute(row, &[&first]).expect("the first row");
        std::thread::scope(|scope| {
            let running = scope.spawn(write);
            assert!(is_waited_for(holder, || running.is_finished()));
            let free = tx.execute(row, &[&second]).map(|_| ());
            drop(tx);
            running.join().expect("writer").expect("the edge is stored");
            free.expect("the write holds no later row while it waits");
        });
    }
}

/// An edge write that meets an erasure still in flight waits for it on the
/// subject lock, then sees the shredded key and is refused. Both a direct write
/// and a batched one take that lock.
#[test]
fn postgres_edge_writes_wait_for_an_erasure_in_flight() {
    let _guard = crate::lock_pg_test();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    let url = crate::db_url::postgres_url_from_env();
    let store = match PostgresStore::open(url.as_str(), kms) {
        Ok(store) => store,
        Err(err) => {
            crate::pg_skip::unreachable_pg_or_skip("assoc erasure race", &err);
            return;
        }
    };
    for batched in [false, true] {
        let bank = unique("b-edge-race");
        let subject = unique("s-edge-race");
        let (a, gone) = (format!("{bank}-a"), format!("{bank}-gone"));
        for (id, owner) in [(&a, "live"), (&gone, subject.as_str())] {
            store
                .create_memory_item(&item(id, &bank, owner), "actor")
                .expect("seed an endpoint");
        }
        let mut eraser = crate::pg_tls::connect(&url).expect("connect");
        let mut erase = eraser.transaction().expect("begin");
        crate::postgres_memory::lock_subject_write_tx(&mut erase, &subject).expect("lock");
        erase
            .execute(
                "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
                 WHERE subject_id = $1",
                &[&subject],
            )
            .expect("shred, uncommitted");
        let link = edge(&format!("{bank}-e"), &bank, &a, &gone);
        let result = std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                if batched {
                    store.apply_batch(&[BatchWrite::PutAssocEdge {
                        edge: link.clone(),
                        actor: "actor".into(),
                    }])
                } else {
                    store.put_assoc_edge(&link)
                }
            });
            // Long enough for the writer to reach the lock; a writer that does
            // not wait has finished, and passed its probe, by then.
            std::thread::sleep(std::time::Duration::from_millis(500));
            erase.commit().expect("commit the erasure");
            writer.join().expect("writer")
        });
        let err = result.expect_err("refused");
        assert_eq!(
            err.code,
            ErrorCode::ErasedSubject,
            "{batched}: {}",
            err.message
        );
    }
}

/// The schema allows a NULL `subject_id`, and no erasure probe can answer for
/// such a row. Reads and edge writes report it, and the store keeps working.
#[test]
fn postgres_a_null_item_subject_is_reported_and_the_store_keeps_working() {
    let _guard = crate::lock_pg_test();
    let scoped = ScopedSchema::new(&crate::db_url::postgres_url_from_env());
    let store = scoped.open();
    let bank = unique("b-null-subject");
    let (good, bad) = (format!("{bank}-good"), format!("{bank}-bad"));
    for id in [&good, &bad] {
        store
            .create_memory_item(&item(id, &bank, "live"), "actor")
            .expect("seed an endpoint");
    }
    scoped
        .execute(&format!(
            "UPDATE items SET subject_id = NULL WHERE id = '{bad}'"
        ))
        .expect("null the subject");
    let link = edge("e-null", &bank, &good, &bad);
    let batch = BatchWrite::PutAssocEdge {
        edge: link.clone(),
        actor: "actor".into(),
    };
    let results = [
        ("get", store.get_memory_item(&bank, &bad).map(drop)),
        ("put edge", store.put_assoc_edge(&link)),
        (
            "reinforce edge",
            store
                .reinforce_assoc_edge(&bank, &good, &bad, 1_000, 0.5)
                .map(drop),
        ),
        ("batch", store.apply_batch(&[batch])),
    ];
    for (call, result) in results {
        let err = result.expect_err(call);
        assert_eq!(
            err.code,
            ErrorCode::ConfigCorrupt,
            "{call}: {}",
            err.message
        );
        assert!(err.message.contains("NULL subject_id"), "{call}");
    }
    let next = store.get_memory_item(&bank, &good).expect("the next call");
    assert!(next.is_some());
    assert!(
        store
            .get_assoc_edge(&bank, "e-null")
            .expect("read")
            .is_none()
    );
}
