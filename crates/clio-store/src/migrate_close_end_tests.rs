// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for one invariant on both backends: closing a row
//! never moves its stored valid end later.
//!
//! ## Owns
//! - The close cases of each closer: invalidate, correct, distilled revision,
//!   triple supersede, triple end
//!
//! ## Does not own
//! - What else a closer does (see each closer's own tests)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::audit_model::CorrectionSpec;
use crate::batch_test_support_tests::{item, store as sqlite, triple};
use crate::db_url::postgres_url_from_env;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit_store::DistilledUnitStore;
use crate::erase_test_support::local_kms;
use crate::migrate::closed_valid_until;
use crate::postgres::PostgresStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{EpisodicType, ItemKind, MemoryItem, TripleRecord};

const STATED: &str = "2026-07-12T00:00:00Z";
const CLOSE: &str = "2026-08-15T00:00:00Z";
const LATER: &str = "2027-01-01T00:00:00Z";

/// A row's stored end, and the end a close at `CLOSE` must leave.
const CASES: [(Option<&str>, &str); 3] =
    [(Some(STATED), STATED), (None, CLOSE), (Some(LATER), CLOSE)];

/// One stored item with a unique bank and the given end.
fn seed(store: &impl Store, end: Option<&str>) -> MemoryItem {
    let mut row = item(&unique("item"), &unique("close-end"));
    row.valid_until = end.map(str::to_owned);
    store.create_memory_item(&row, "tester").unwrap();
    row
}

fn assert_item_end(store: &impl Store, row: &MemoryItem, stored: Option<&str>, want: &str) {
    let got = store
        .get_memory_item(&row.bank_id, &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(got.valid_until.as_deref(), Some(want), "stored {stored:?}");
}

fn invalidate<S: Store + DistilledUnitStore>(store: &S) {
    for (stored, want) in CASES {
        let row = seed(store, stored);
        store
            .invalidate_item(&row.bank_id, &row.id, CLOSE, CLOSE, None, "tester")
            .unwrap();
        assert_item_end(store, &row, stored, want);
    }
}

fn correct<S: Store + DistilledUnitStore>(store: &S) {
    for (stored, want) in CASES {
        let row = seed(store, stored);
        let mut new_item = item(&unique("item"), &row.bank_id);
        new_item.subject_id = row.subject_id.clone();
        new_item.valid_from = CLOSE.into();
        new_item.tx_from = CLOSE.into();
        store
            .correct_item(&CorrectionSpec {
                bank_id: row.bank_id.clone(),
                prior_item_id: row.id.clone(),
                new_item,
                reason: "wrong value".into(),
                actor: "tester".into(),
                timestamp: CLOSE.into(),
            })
            .unwrap();
        assert_item_end(store, &row, stored, want);
    }
}

fn distilled_revision<S: Store + DistilledUnitStore>(store: &S) {
    for (stored, want) in CASES {
        let (bank, subject, hub) = (unique("close-end"), unique("subject"), unique("hub"));
        let id = format!("hub-distill:{bank}:{hub}");
        let mut prior = hub_item(&bank, &id, &subject, &hub, &[]);
        prior.valid_until = stored.map(str::to_owned);
        store
            .commit_distilled_unit(&prior, &record(&bank, &id, &hub, &[]), "tester")
            .unwrap();
        let mut next = record(&bank, &id, &hub, &[]);
        next.revision = 2;
        next.distilled_at = CLOSE.into();
        let new_item = hub_item(&bank, &next.current_revision_item_id(), &subject, &hub, &[]);
        store
            .revise_distilled_unit(&next, &new_item, "tester")
            .unwrap();
        assert_item_end(store, &prior, stored, want);
    }
}

/// One discrete edge with its carrier item, both starting at `from`.
fn add_edge(store: &impl Store, bank: &str, from: &str, end: Option<&str>) -> TripleRecord {
    let mut carrier = item(&unique("item"), bank);
    carrier.kind = ItemKind::Episodic;
    carrier.category = None;
    carrier.episodic_type = Some(EpisodicType::Triple);
    let mut edge = triple(bank, &carrier.id);
    for stamp in [&mut carrier.valid_from, &mut carrier.tx_from] {
        *stamp = from.into();
    }
    edge.valid_from = from.into();
    edge.tx_from = from.into();
    edge.valid_until = end.map(str::to_owned);
    store
        .commit_triple_add(&carrier, &edge, true, "tester")
        .unwrap();
    edge
}

fn assert_edge_end(store: &impl Store, edge: &TripleRecord, stored: Option<&str>, want: &str) {
    let got = store.get_triple(&edge.bank_id, &edge.id).unwrap().unwrap();
    assert!(got.tx_until.is_some(), "the edge was not closed");
    assert_eq!(got.valid_until.as_deref(), Some(want), "stored {stored:?}");
}

fn triple_supersede<S: Store + DistilledUnitStore>(store: &S) {
    for (stored, want) in CASES {
        let bank = unique("close-end");
        let prior = add_edge(store, &bank, "2026-01-01T00:00:00Z", stored);
        add_edge(store, &bank, CLOSE, None);
        assert_edge_end(store, &prior, stored, want);
    }
}

fn triple_end<S: Store + DistilledUnitStore>(store: &S) {
    for (stored, want) in CASES {
        let bank = unique("close-end");
        let edge = add_edge(store, &bank, "2026-01-01T00:00:00Z", stored);
        store
            .triple_end(&bank, &edge.subject, &edge.predicate, None, CLOSE, CLOSE)
            .unwrap();
        assert_edge_end(store, &edge, stored, want);
    }
}

/// What no write path stores today: a released row's offset or bare date, and
/// a close dated before the row began.
#[test]
fn closed_valid_until_compares_instants() {
    let from = "2026-01-01T00:00:00Z";
    let offset = "2026-08-15T01:00:00+02:00";
    assert_eq!(closed_valid_until(from, Some(offset), CLOSE), offset);
    assert_eq!(
        closed_valid_until(from, Some("2026-07-12"), CLOSE),
        "2026-07-12"
    );
    assert_eq!(
        closed_valid_until(from, Some(LATER), "2025-06-01T00:00:00Z"),
        LATER
    );
    assert_eq!(closed_valid_until(from, Some("never"), CLOSE), CLOSE);
}

fn on_postgres(case: fn(&PostgresStore)) {
    let _guard = crate::lock_pg_test();
    let url = postgres_url_from_env();
    match PostgresStore::open(&url, local_kms()) {
        Ok(store) => case(&store),
        Err(err) => crate::pg_skip::unreachable_pg_or_skip("postgres close-end tests", &err),
    }
}

macro_rules! on_both {
    ($($case:ident => $sqlite:ident, $postgres:ident;)*) => {$(
        #[test]
        fn $sqlite() {
            $case(&sqlite());
        }

        #[test]
        fn $postgres() {
            on_postgres($case);
        }
    )*};
}

on_both! {
    invalidate => sqlite_invalidate_keeps_the_earlier_end, postgres_invalidate_keeps_the_earlier_end;
    correct => sqlite_correct_keeps_the_earlier_end, postgres_correct_keeps_the_earlier_end;
    distilled_revision =>
        sqlite_revision_keeps_the_earlier_end, postgres_revision_keeps_the_earlier_end;
    triple_supersede =>
        sqlite_supersede_keeps_the_earlier_end, postgres_supersede_keeps_the_earlier_end;
    triple_end => sqlite_triple_end_keeps_the_earlier_end, postgres_triple_end_keeps_the_earlier_end;
}
