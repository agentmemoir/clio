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
//!   triple supersede, triple end, including a close dated before a row began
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
use crate::migrate::{began_after_close, closed_valid_until};
use crate::postgres::PostgresStore;
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{AmError, EpisodicType, ErrorCode, ItemKind, MemoryItem, TripleRecord};

const START: &str = "2026-01-01T00:00:00Z";
const STATED: &str = "2026-07-12T00:00:00Z";
const CLOSE: &str = "2026-08-15T00:00:00Z";
const LATER: &str = "2027-01-01T00:00:00Z";

/// A released build stored what its caller gave, such as a stamp with no zone
/// or a value that is no stamp.
const ZONELESS_STATED: &str = "2026-07-12T10:00:00";
const ZONELESS_LATER: &str = "2027-01-01T10:00:00";
const UNREADABLE: &str = "next spring";

/// A start after `CLOSE`, so the close is dated before the row began.
const LATE_START: &str = "2026-09-01T00:00:00";

/// (row start, stored end, end a close at `CLOSE` leaves; `None`: refused)
const CASES: [(&str, Option<&str>, Option<&str>); 8] = [
    (START, Some(STATED), Some(STATED)),
    (START, None, Some(CLOSE)),
    (START, Some(LATER), Some(CLOSE)),
    (START, Some(ZONELESS_STATED), Some(ZONELESS_STATED)),
    (START, Some(ZONELESS_LATER), Some(CLOSE)),
    (START, Some(UNREADABLE), Some(UNREADABLE)),
    (LATE_START, None, None),
    (LATE_START, Some(UNREADABLE), None),
];

/// One row after a close: what the close returned, the end the row holds, and
/// whether it is closed.
struct After {
    result: Result<(), AmError>,
    end: Option<String>,
    closed: bool,
}

/// `late_stated` is what a closer does with a readable stated end on a row that
/// begins after the close: an item close is refused, a triple close keeps it.
fn run<S>(store: &S, close: fn(&S, &str, Option<&str>) -> After, late_stated: Option<&str>) {
    let late = (LATE_START, Some(LATER), late_stated);
    for (from, stored, want) in CASES.into_iter().chain([late]) {
        let case = format!("start {from}, stored end {stored:?}");
        let after = close(store, from, stored);
        if want.is_some() {
            after.result.expect(&case);
        } else {
            let code = after.result.expect_err(&case).code;
            assert_eq!(code, ErrorCode::InvalidArgument, "{case}");
        }
        assert_eq!(after.closed, want.is_some(), "{case}");
        assert_eq!(after.end.as_deref(), want.or(stored), "{case}");
    }
}

/// One stored item with a unique bank and the given interval.
fn seed(store: &impl Store, from: &str, end: Option<&str>) -> MemoryItem {
    let mut row = item(&unique("item"), &unique("close-end"));
    row.valid_from = from.into();
    row.valid_until = end.map(str::to_owned);
    store.create_memory_item(&row, "tester").unwrap();
    row
}

fn item_after(store: &impl Store, row: &MemoryItem, result: Result<(), AmError>) -> After {
    let got = store
        .get_memory_item(&row.bank_id, &row.id)
        .unwrap()
        .unwrap();
    After {
        result,
        end: got.valid_until,
        closed: got.tx_until.is_some(),
    }
}

fn invalidate<S: Store>(store: &S, from: &str, stored: Option<&str>) -> After {
    let row = seed(store, from, stored);
    let result = store.invalidate_item(&row.bank_id, &row.id, CLOSE, CLOSE, None, "tester");
    item_after(store, &row, result.map(drop))
}

fn correct<S: Store>(store: &S, from: &str, stored: Option<&str>) -> After {
    let row = seed(store, from, stored);
    let mut new_item = item(&unique("item"), &row.bank_id);
    new_item.subject_id = row.subject_id.clone();
    new_item.valid_from = CLOSE.into();
    new_item.tx_from = CLOSE.into();
    let result = store.correct_item(&CorrectionSpec {
        bank_id: row.bank_id.clone(),
        prior_item_id: row.id.clone(),
        new_item,
        reason: "wrong value".into(),
        actor: "tester".into(),
        timestamp: CLOSE.into(),
    });
    item_after(store, &row, result.map(drop))
}

fn distilled_revision<S: Store + DistilledUnitStore>(
    store: &S,
    from: &str,
    stored: Option<&str>,
) -> After {
    let (bank, subject, hub) = (unique("close-end"), unique("subject"), unique("hub"));
    let id = format!("hub-distill:{bank}:{hub}");
    let mut prior = hub_item(&bank, &id, &subject, &hub, &[]);
    prior.valid_from = from.into();
    prior.valid_until = stored.map(str::to_owned);
    store
        .commit_distilled_unit(&prior, &record(&bank, &id, &hub, &[]), "tester")
        .unwrap();
    let mut next = record(&bank, &id, &hub, &[]);
    next.revision = 2;
    next.distilled_at = CLOSE.into();
    let new_item = hub_item(&bank, &next.current_revision_item_id(), &subject, &hub, &[]);
    let result = store.revise_distilled_unit(&next, &new_item, "tester");
    item_after(store, &prior, result)
}

/// One discrete edge and its carrier item, valid from `from`.
fn add_edge(
    store: &impl Store,
    bank: &str,
    from: &str,
    end: Option<&str>,
) -> (TripleRecord, Result<(), AmError>) {
    let mut carrier = item(&unique("item"), bank);
    carrier.kind = ItemKind::Episodic;
    carrier.category = None;
    carrier.episodic_type = Some(EpisodicType::Triple);
    carrier.valid_from = from.into();
    let mut edge = triple(bank, &carrier.id);
    edge.valid_from = from.into();
    edge.valid_until = end.map(str::to_owned);
    let result = store.commit_triple_add(&carrier, &edge, true, "tester");
    (edge, result.map(drop))
}

fn edge_after(store: &impl Store, edge: &TripleRecord, result: Result<(), AmError>) -> After {
    let got = store.get_triple(&edge.bank_id, &edge.id).unwrap().unwrap();
    After {
        result,
        end: got.valid_until,
        closed: got.tx_until.is_some(),
    }
}

fn triple_supersede<S: Store>(store: &S, from: &str, stored: Option<&str>) -> After {
    let bank = unique("close-end");
    let (prior, added) = add_edge(store, &bank, from, stored);
    added.unwrap();
    let (_, result) = add_edge(store, &bank, CLOSE, None);
    edge_after(store, &prior, result)
}

fn triple_end<S: Store>(store: &S, from: &str, stored: Option<&str>) -> After {
    let bank = unique("close-end");
    let (edge, added) = add_edge(store, &bank, from, stored);
    added.unwrap();
    let result = store.triple_end(&bank, &edge.subject, &edge.predicate, None, CLOSE, CLOSE);
    edge_after(store, &edge, result.map(drop))
}

/// What the cases above do not reach: an offset, a bare date, and a close that
/// is no stamp.
#[test]
fn closed_valid_until_compares_instants() {
    let offset = "2026-08-15T01:00:00+02:00";
    assert_eq!(closed_valid_until(START, Some(offset), CLOSE), offset);
    assert_eq!(
        closed_valid_until(START, Some("2026-07-12"), CLOSE),
        "2026-07-12"
    );
    assert_eq!(closed_valid_until(START, Some(LATER), UNREADABLE), LATER);
}

/// Which rows a peer's close at `CLOSE` leaves alone: (row start, stored end, record time).
#[test]
fn a_peer_close_leaves_a_later_period_alone() {
    let later = |from, stored, recorded| began_after_close(from, stored, recorded, CLOSE, CLOSE);
    assert!(later(LATE_START, None, LATE_START));
    assert!(
        later(LATE_START, None, START),
        "no end the close could keep"
    );
    assert!(later(LATE_START, Some(LATER), LATE_START));
    assert!(
        !later(LATE_START, Some(LATER), START),
        "retracted before it began"
    );
    assert!(!later(START, None, LATE_START), "it began before the close");
    assert!(!later(CLOSE, None, CLOSE), "the same instant");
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
    ($($case:ident, $late_stated:expr => $sqlite:ident, $postgres:ident;)*) => {$(
        #[test]
        fn $sqlite() {
            run(&sqlite(), $case, $late_stated);
        }

        #[test]
        fn $postgres() {
            on_postgres(|store| run(store, $case, $late_stated));
        }
    )*};
}

on_both! {
    invalidate, None =>
        sqlite_invalidate_keeps_the_earlier_end, postgres_invalidate_keeps_the_earlier_end;
    correct, None => sqlite_correct_keeps_the_earlier_end, postgres_correct_keeps_the_earlier_end;
    distilled_revision, None =>
        sqlite_revision_keeps_the_earlier_end, postgres_revision_keeps_the_earlier_end;
    triple_supersede, Some(LATER) =>
        sqlite_supersede_keeps_the_earlier_end, postgres_supersede_keeps_the_earlier_end;
    triple_end, Some(LATER) =>
        sqlite_triple_end_keeps_the_earlier_end, postgres_triple_end_keeps_the_earlier_end;
}
