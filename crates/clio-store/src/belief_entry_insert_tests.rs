// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for tests of what one trajectory row keeps: the
//! confidence value as received, and the read order of one `as_of`.
//!
//! ## Owns
//! - Round trip of a confidence that needs more than 15 digits (Postgres)
//! - Read order across a digit boundary of the entry id sequence (both backends)
//!
//! ## Does not own
//! - The belief store contract (see `belief_store_belief_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{insert_entry_pg, insert_entry_sqlite};
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::belief_store::{BeliefStore, entry_id};
use crate::dek::LocalDevKms;
use crate::migrate::IntoAmError;
use crate::postgres_belief::postgres_belief_context_tests::open_pg;
use crate::sqlite::SqliteStore;
use crate::test_unique::unique;
use clio_types::{ConfidenceEntry, SourceType};
use std::sync::Arc;

fn entry(confidence: f64, evidence: &str) -> ConfidenceEntry {
    ConfidenceEntry::new(
        "2026-06-02",
        confidence,
        evidence,
        SourceType::AgentInferred,
    )
    .expect("entry")
}

/// Sequence 9 is written before sequence 10 at the same clock reading.
fn across_a_digit(belief_id: &str) -> [(String, ConfidenceEntry); 2] {
    [(9, "ninth"), (10, "tenth")].map(|(seq, evidence)| {
        let id = entry_id(belief_id, "2026-06-02", 1, seq);
        (id, entry(0.5, evidence))
    })
}

fn evidence_of(store: &dyn BeliefStore, bank: &str, id: &str) -> Vec<String> {
    let history = store.belief_history(bank, id, None).expect("history");
    history.into_iter().map(|e| e.evidence_ref).collect()
}

#[test]
fn postgres_keeps_the_confidence_it_received() {
    let (_guard, store, _kms) = open_pg();
    let (bank, id) = (unique("pg-digits-bank"), unique("pg-digits"));
    let sum: f64 = 0.1 + 0.2;
    let mut belief = mk_belief(&id, &bank, &unique("pg-digits-subject"));
    belief.confidence_history = vec![entry(sum, "created")];
    store.create_belief(&belief, "agent").unwrap();
    store
        .append_confidence(&bank, &id, &entry(sum / 3.0, "appended"), "agent")
        .unwrap();

    let history = store.belief_history(&bank, &id, None).unwrap();
    let held: Vec<u64> = history.iter().map(|e| e.confidence.to_bits()).collect();
    assert_eq!(held, [sum.to_bits(), (sum / 3.0).to_bits()]);
}

#[test]
fn sqlite_entries_of_one_as_of_read_in_insertion_order() {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("sqlite");
    let belief = mk_belief("order", "bank-order", "subject-order");
    store.create_belief(&belief, "agent").unwrap();
    store
        .with_conn(|conn| {
            let tx = conn.transaction().am("test tx")?;
            for (id, entry) in across_a_digit("order") {
                insert_entry_sqlite(&tx, &id, "order", &entry, "2026-06-02")?;
            }
            tx.commit().am("test commit")
        })
        .unwrap();

    let read = evidence_of(&store, "bank-order", "order");
    assert_eq!(read[1..], ["ninth", "tenth"]);
}

#[test]
fn postgres_entries_of_one_as_of_read_in_insertion_order() {
    let (_guard, store, _kms) = open_pg();
    let (bank, id) = (unique("pg-order-bank"), unique("pg-order"));
    let belief = mk_belief(&id, &bank, &unique("pg-order-subject"));
    store.create_belief(&belief, "agent").unwrap();
    store
        .with_client(|client| {
            let mut tx = client.transaction().am("test tx")?;
            for (entry_id, entry) in across_a_digit(&id) {
                insert_entry_pg(&mut tx, &entry_id, &id, &entry, "2026-06-02")?;
            }
            tx.commit().am("test commit")
        })
        .unwrap();

    let read = evidence_of(&store, &bank, &id);
    assert_eq!(read[1..], ["ninth", "tenth"]);
}
