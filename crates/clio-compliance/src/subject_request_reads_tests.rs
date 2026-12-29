// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the operator reads over the requests and erasures of one
//! bank, with scenarios both backends run.
//!
//! ## Owns
//! - The scenarios, generic over the store, and their SQLite runs
//! - The privileged actor gate of the four paged reads
//!
//! ## Does not own
//! - The Postgres runs (`subject_request_reads_pg_tests`)
//! - The status fold and the request verbs (`subject_request_service_*_tests`)
//!
//! ## Boundary
//!
//! Tests here break when what a read answers, its order, its paging, or its gate
//! changes.
//!
//! Test-only. Never compiled into production builds.

use super::{list_erasures, list_requests, list_subject_banks, list_subjects, report};
use crate::erase::EraseVecSink;
use crate::inventory_fixture::FixtureDir;
use crate::subject_request::{
    FinalOutcome, PeerEnablement, RequestCommand, RequestKind, RequestScope, RequestState,
    VerificationResult,
};
use crate::subject_request_service::{
    SubjectRequestEnv, apply_command, complete_path, open, record_copy, retry_erasure,
};
use crate::subject_request_service_fixtures::{
    copy_row, ctx, item, persist, record, retry_args, store,
};
use crate::subject_request_store_wiring::record_to_row;
use crate::test_unique::unique;
use clio_store::{
    BankScopeStore, ComplianceStore, CopyInventoryStore, DurableRequestRow, DurableRequestStore,
    LocalEventStore, PeerActionStore, Store, SubjectItemCount, SyncStore,
};
use clio_types::{Actor, Bank, ErrorCode, OpContext};
use std::collections::BTreeSet;

/// Every store trait a scenario reads or writes through.
pub(super) trait Backend:
    Store
    + BankScopeStore
    + ComplianceStore
    + CopyInventoryStore
    + DurableRequestStore
    + LocalEventStore
    + PeerActionStore
    + SyncStore
    + Sized
{
    fn env(&self) -> SubjectRequestEnv<'_> {
        SubjectRequestEnv {
            durable: self,
            events: self,
            peers: self,
            copies: self,
            audit: self,
        }
    }
}

impl Backend for clio_store::SqliteStore {}
impl Backend for clio_store::PostgresStore {}

fn subject(bank: &str, subject: &str) -> RequestScope {
    RequestScope::Subject {
        bank_id: bank.to_owned(),
        subject_id: subject.to_owned(),
    }
}

/// Open one erasure request of `subject_id` in `bank`.
fn opened(store: &impl Backend, bank: &str, request_id: &str, subject_id: &str) {
    open(
        &store.env(),
        &ctx(bank),
        request_id,
        RequestKind::Erasure,
        &subject(bank, subject_id),
        PeerEnablement::NotApplicable,
        &[],
        &[],
        Some(VerificationResult::Verified),
        Some("2026-02-01T00:00:00Z".to_owned()),
    )
    .expect("the request opens");
}

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

/// Erase `subject_id` from `bank` under the stored request `request_id`.
fn erased(
    store: &impl Backend,
    bank: &str,
    request_id: &str,
    subject_id: &str,
    basis: &str,
    at: &str,
) {
    let dir = FixtureDir::create(&unique("reads-erase"));
    let journal = dir.path().join("erasure-journal.json");
    let (ctx, sink) = (ctx(bank), EraseVecSink::default());
    let mut args = retry_args(
        store,
        &ctx,
        &sink,
        &journal,
        request_id,
        subject_id,
        &SALT[..],
    );
    args.legal_basis = basis;
    args.timestamp = at;
    let run = retry_erasure(&store.env(), &ctx, request_id, &args, &[bank.to_owned()])
        .expect("the erasure runs");
    assert_eq!(run.unfinished_reason, None);
}

fn seed(store: &impl Backend, bank: &str, subjects: &[&str]) {
    for subject in subjects {
        store
            .create_memory_item(&item(bank, subject), "tester")
            .expect("seed");
    }
}

/// UTC `YYYY-MM-DDThh:mm:ssZ`, the form every stored stamp has.
fn assert_stamp(stamp: Option<&String>) {
    let stamp = stamp.expect("the time is recorded");
    assert_eq!(clio_store::canonical_stamp(stamp).as_ref(), Some(stamp));
}

pub(super) fn run_request_list(store: &impl Backend) {
    opened(store, "bank-a", "req-b", "subject-1");
    opened(store, "bank-a", "req-A", "subject-2");
    opened(store, "bank-a", "req-c", "subject-3");
    opened(store, "bank-b", "req-other", "subject-1");
    let good = record_to_row(&record("req-broken", RequestState::Received));
    let broken = DurableRequestRow {
        record: "{".to_owned(),
        ..good
    };
    DurableRequestStore::save(store, &broken).expect("a damaged row is stored");

    let (rows, total) = list_requests(store, &ctx("bank-a"), 50, 0).expect("the list reads");
    let ids: Vec<&str> = rows.iter().map(|row| row.request_id.as_str()).collect();
    assert_eq!((ids, total), (vec!["req-A", "req-b", "req-c"], 3));
    let first = &rows[0];
    assert_eq!(first.kind, RequestKind::Erasure);
    assert_eq!(first.scope, subject("bank-a", "subject-2"));
    assert_eq!(first.state, RequestState::InProgress);
    assert_eq!(first.verification, Some(VerificationResult::Verified));
    assert_eq!(first.deadline.as_deref(), Some("2026-02-01T00:00:00Z"));
    assert_stamp(first.opened_at.as_ref());
    assert_eq!(first.finished_at, None);

    let (rows, total) = list_requests(store, &ctx("bank-a"), 1, 1).expect("a page reads");
    assert_eq!(
        (rows[0].request_id.as_str(), rows.len(), total),
        ("req-b", 1, 3)
    );
}

pub(super) fn run_request_times(store: &impl Backend) {
    let (env, ctx) = (store.env(), ctx("bank-a"));
    let refuse = RequestCommand::Refuse {
        rationale: "not verified".to_owned(),
    };
    opened(store, "bank-a", "req-new", "subject-1");
    let before = report(&env, store, &ctx, "req-new").expect("reads");
    assert_stamp(before.opened_at.as_ref());
    assert_eq!(before.finished_at, None);
    complete_path(&env, &ctx, "req-new", "store").expect("an ordinary change");
    let changed = report(&env, store, &ctx, "req-new").expect("reads");
    assert_eq!(
        (changed.opened_at, changed.finished_at),
        (before.opened_at.clone(), None)
    );
    apply_command(&env, &ctx, "req-new", &refuse).expect("the request ends");
    let after = report(&env, store, &ctx, "req-new").expect("reads");
    assert_eq!(after.opened_at, before.opened_at);
    assert_stamp(after.finished_at.as_ref());

    // A row an earlier build wrote: it holds neither time.
    persist(store, &record("req-old", RequestState::InProgress));
    let old = report(&env, store, &ctx, "req-old").expect("an old row loads");
    let json = serde_json::to_value(&old).expect("serializes");
    assert_eq!(
        (&json["opened_at"], &json["finished_at"]),
        (&serde_json::Value::Null, &serde_json::Value::Null)
    );
    assert!(
        json.get("opened_at").is_some(),
        "an unknown time is null, not absent"
    );
    apply_command(&env, &ctx, "req-old", &refuse).expect("an old row still saves");
    let old = report(&env, store, &ctx, "req-old").expect("reads");
    assert_eq!(old.opened_at, None);
    assert_stamp(old.finished_at.as_ref());
}

pub(super) fn run_request_report(store: &impl Backend) {
    let (env, bank) = (store.env(), ctx("bank-a"));
    seed(store, "bank-a", &["subject-1"]);
    opened(store, "bank-a", "req-1", "subject-1");
    opened(store, "bank-a", "req-2", "subject-2");
    let empty = report(&env, store, &bank, "req-1").expect("reads");
    assert_eq!((empty.copies, empty.legal_bases), (vec![], BTreeSet::new()));

    for (copy, request) in [
        ("copy-b", "req-1"),
        ("copy-a", "req-1"),
        ("copy-c", "req-2"),
    ] {
        let row = copy_row(copy, request, "pending", Some("offline"));
        record_copy(&env, &bank, &row).expect("the copy records");
    }
    erased(
        store,
        "bank-a",
        "req-1",
        "subject-1",
        "GDPR_ART_17",
        "2026-01-01T00:00:00Z",
    );
    let full = report(&env, store, &bank, "req-1").expect("reads");
    assert_eq!(full.legal_bases, BTreeSet::from(["GDPR_ART_17".to_owned()]));
    let json = serde_json::to_value(&full).expect("serializes");
    assert_eq!(
        json["request_id"], "req-1",
        "the status fields stay at the top"
    );
    assert_eq!(
        json["copies"],
        serde_json::json!([
            {"copy_id": "copy-a", "custody": "clio", "owner": "harness",
             "required_action": "erase", "state": "pending",
             "exception_reason": "offline", "updated_at": "2026-01-01T00:00:00Z"},
            {"copy_id": "copy-b", "custody": "clio", "owner": "harness",
             "required_action": "erase", "state": "pending",
             "exception_reason": "offline", "updated_at": "2026-01-01T00:00:00Z"},
        ])
    );
    let err = report(&env, store, &ctx("bank-b"), "req-1").expect_err("another bank");
    assert_eq!(err.code, ErrorCode::Forbidden);
}

pub(super) fn run_erasure_list(store: &impl Backend) {
    seed(store, "bank-a", &["subject-1", "subject-1", "subject-2"]);
    seed(store, "bank-b", &["subject-3"]);
    for (bank, request, subject, basis, at) in [
        (
            "bank-a",
            "req-1",
            "subject-1",
            "GDPR_ART_17",
            "2026-01-01T00:00:00Z",
        ),
        (
            "bank-a",
            "req-2",
            "subject-2",
            "CONSENT_WITHDRAWN",
            "2026-01-02T00:00:00Z",
        ),
        (
            "bank-b",
            "req-3",
            "subject-3",
            "GDPR_ART_17",
            "2026-01-03T00:00:00Z",
        ),
    ] {
        opened(store, bank, request, subject);
        erased(store, bank, request, subject, basis, at);
    }
    let (rows, total) = list_erasures(store, &ctx("bank-a"), 50, 0).expect("the list reads");
    let seen: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.request_id.as_str(),
                row.legal_basis.as_str(),
                row.erased_at.as_str(),
                row.item_count,
            )
        })
        .collect();
    assert_eq!(
        (seen, total),
        (
            vec![
                ("req-2", "CONSENT_WITHDRAWN", "2026-01-02T00:00:00Z", 1),
                ("req-1", "GDPR_ART_17", "2026-01-01T00:00:00Z", 2),
            ],
            2
        )
    );
    assert_eq!(rows[0].categories, BTreeSet::from(["persona".to_owned()]));
    assert_ne!(rows[0].subject_hash, rows[1].subject_hash);
    let text = serde_json::to_string(&rows).expect("serializes");
    assert!(
        !text.contains("subject-"),
        "a subject id is published: {text}"
    );
    assert!(
        !text.contains("svc-item"),
        "an item id is published: {text}"
    );
    let (page, total) = list_erasures(store, &ctx("bank-a"), 1, 1).expect("a page reads");
    assert_eq!((page, total), (vec![rows[1].clone()], 2));
}

pub(super) fn run_subject_lists(store: &impl Backend) {
    seed(store, "bank-a", &["subject-1", "subject-1", "subject-2"]);
    seed(store, "bank-b", &["subject-1"]);
    seed(store, "bank-c", &["subject-1"]);
    let harness = ctx("bank-a");
    let count = |subject: &str, items| SubjectItemCount {
        subject_id: subject.to_owned(),
        items,
    };
    assert_eq!(
        list_subjects(store, &harness, 50, 0).expect("the list reads"),
        (vec![count("subject-1", 2), count("subject-2", 1)], 2)
    );

    let banks = |granted: &[&str], limit, offset| {
        let covers = |bank: &str| granted.contains(&bank);
        list_subject_banks(store, store, &harness, "subject-1", &covers, limit, offset)
            .expect("the banks read")
    };
    let all = ["bank-a", "bank-b", "bank-c"];
    assert_eq!(banks(&all, 50, 0), (all.map(str::to_owned).to_vec(), 3));
    assert_eq!(banks(&all, 1, 1), (vec!["bank-b".to_owned()], 3));
    let mine = banks(&["bank-a", "bank-b"], 50, 0);
    assert_eq!(mine, (vec!["bank-a".to_owned(), "bank-b".to_owned()], 2));

    // An erased bank keeps its key row and holds nothing.
    for bank in ["bank-c", "bank-b"] {
        opened(store, bank, &format!("req-{bank}"), "subject-1");
        erased(
            store,
            bank,
            &format!("req-{bank}"),
            "subject-1",
            "GDPR_ART_17",
            "2026-01-01T00:00:00Z",
        );
        if bank == "bank-c" {
            assert_eq!(
                banks(&["bank-a", "bank-b"], 50, 0),
                mine,
                "a bank outside the grant changed the answer"
            );
        }
    }
    assert_eq!(banks(&all, 50, 0), (vec!["bank-a".to_owned()], 1));
    assert_eq!(
        list_subjects(store, &ctx("bank-b"), 50, 0).expect("the list reads"),
        (vec![], 0),
        "the rows an erasure leaves hold nothing"
    );
}

#[test]
fn sqlite_lists_the_requests_of_one_bank() {
    run_request_list(&store());
}

#[test]
fn sqlite_records_when_a_request_opens_and_finishes() {
    run_request_times(&store());
}

#[test]
fn sqlite_reports_copies_and_legal_bases() {
    run_request_report(&store());
}

#[test]
fn sqlite_lists_past_erasures_without_ids() {
    run_erasure_list(&store());
}

#[test]
fn sqlite_lists_subjects_and_their_granted_banks() {
    run_subject_lists(&store());
}

/// A request that completes gets its end time as a refused one does.
#[test]
fn a_completed_request_is_stamped_once() {
    let (store, bank) = (store(), ctx("bank-a"));
    let mut done = record("req-done", RequestState::Final(FinalOutcome::Completed));
    done.opened_at = Some("2026-01-01T00:00:00Z".to_owned());
    done.finished_at = Some("2026-01-02T00:00:00Z".to_owned());
    persist(&store, &done);
    crate::subject_request_store_wiring::record_retention_exception(
        &bank, &store, "req-done", "hold",
    )
    .expect("an exception is recorded on a finished request");
    let after = report(&store.env(), &store, &bank, "req-done").expect("reads");
    assert_eq!(
        after.finished_at, done.finished_at,
        "a later save keeps the end time"
    );
}

#[test]
fn every_paged_read_refuses_an_unprivileged_actor() {
    let store = store();
    let agent = OpContext::new(Bank::new("bank-a".to_owned()), Actor::Agent);
    let refusals = [
        list_requests(&store, &agent, 50, 0).map(|_| ()),
        list_erasures(&store, &agent, 50, 0).map(|_| ()),
        list_subjects(&store, &agent, 50, 0).map(|_| ()),
        list_subject_banks(&store, &store, &agent, "subject-1", &|_| true, 50, 0).map(|_| ()),
    ];
    for refusal in refusals {
        assert_eq!(
            refusal.expect_err("an agent reads").code,
            ErrorCode::Forbidden
        );
    }
}
