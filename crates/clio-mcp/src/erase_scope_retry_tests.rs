// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which retry of a started whole-bank
//! erasure a bound credential may run, on both backends.
//!
//! ## Owns
//! - A subject that only sync copies held, after its purge and before its settle
//! - The refusal of another subject, and of a request that covers another bank
//!
//! ## Does not own
//! - The reach of a first erasure (`erase_scope_tests`)
//! - The banks of a started request (`clio-compliance`)
//!
//! ## Boundary
//!
//! Tests here break when a retry reaches more, or less, than its request started.
//!
//! Test-only. Never compiled into production builds.
//! The tests share `erase_journal_serial`, because each writes the deployment's
//! erasure journal.

use super::ERASE_SCOPE_REFUSAL;
use super::erase_scope_tests::{Case, MINE, OTHER, Raw, STAMP, run, unique};
use crate::runtime::McpState;
use crate::subject_request_tools::subject_request_tools_scenario_tests::{
    FailingOutcomeEvents, add_pending_peer, call, with_events,
};
use clio_store::{
    CopyOwner, ERASED_SYNC_PAYLOAD, PostgresStore, ScopedSchema, SqliteStore, SyncJournalRow,
    composite_row_id, lock_pg_test,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Keep one sync copy of `subject` in `MINE`, and nothing else of it.
fn store_copy(case: &Case, subject: &str) {
    let id = format!("change-{subject}");
    let row_id = composite_row_id(&[MINE, &id]);
    let kms = case.state.kms.as_ref();
    kms.ensure_dek(subject).unwrap();
    let sealed = kms
        .encrypt("journal.content", &row_id, subject, b"{}")
        .unwrap();
    case.raw
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: id.clone(),
            bank_id: MINE.into(),
            entity_kind: "item".into(),
            entity_id: format!("entity-{subject}"),
            op: "upsert".into(),
            transaction_time: STAMP.into(),
            device_id: "device".into(),
            content_hash: id,
            content_sealed: Some(serde_json::to_string(&sealed).unwrap()),
            client_encrypted: false,
            admission_receipt: None,
            created_at: STAMP.into(),
            copy_owner: Some(CopyOwner {
                subjects: vec![subject.to_owned()],
                ..CopyOwner::default()
            }),
        })
        .unwrap();
}

fn retry(state: &McpState, request: &str, subject: &str) -> Value {
    call(
        state,
        "subject_request_retry",
        json!({"bank": MINE, "request_id": request, "subject_id": subject,
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    )
}

/// A whole-bank request of the bound caller that purged the one copy of its subject and
/// could not record the end of the erasure. Returns the caller, the request, and the subject.
fn purged_and_unsettled(case: &Case) -> (McpState, String, String) {
    let caller = case.bound();
    let (request, subject) = (case.subject("request"), case.subject("copied"));
    store_copy(case, &subject);
    let started = call(
        &caller,
        "subject_request_start",
        json!({"bank": MINE, "kind": "erasure", "request_id": request}),
    );
    assert_eq!(started["ok"], json!(true), "{started}");
    let inner = Arc::clone(&caller.events);
    let failing = with_events(&caller, Arc::new(FailingOutcomeEvents { inner }));
    let stopped = retry(&failing, &request, &subject);
    assert_eq!(stopped["code"], json!("internal"), "{stopped}");
    assert_eq!(stopped["erased_banks"], json!([MINE]), "{stopped}");
    let copies = case.raw.journal_list_since(MINE, 0, 10).unwrap();
    assert_eq!(
        copies[0].content_sealed.as_deref(),
        Some(ERASED_SYNC_PAYLOAD)
    );
    (caller, request, subject)
}

/// No bank holds the subject any more, and the same retry still ends the erasure. A
/// subject the request did not start with is refused as one that no bank holds.
fn the_same_retry_ends_the_erasure(case: &Case) {
    let (caller, request, subject) = purged_and_unsettled(case);
    let other = retry(&caller, &request, &case.subject("nobody"));
    assert_eq!(other["message"], json!(ERASE_SCOPE_REFUSAL), "{other}");

    let ended = retry(&caller, &request, &subject);
    assert_eq!(ended["ok"], json!(true), "{ended}");
    assert_eq!(caller.events.pending_actions().unwrap(), [""; 0]);
}

/// The request also covers a bank outside the grant, so the bound caller cannot retry it.
fn a_request_beyond_the_grant_is_refused(case: &Case) {
    let (caller, request, subject) = purged_and_unsettled(case);
    add_pending_peer(&case.state, &request, OTHER);
    let refused = retry(&caller, &request, &subject);
    assert_eq!(refused["message"], json!(ERASE_SCOPE_REFUSAL), "{refused}");
}

const SCENARIOS: [fn(&Case); 2] = [
    the_same_retry_ends_the_erasure,
    a_request_beyond_the_grant_is_refused,
];

#[test]
fn a_whole_bank_retry_keeps_its_scope_on_sqlite() {
    for scenario in SCENARIOS {
        let db = std::env::temp_dir().join(format!("clio-erase-retry-{}.db", unique("sqlite")));
        let open = |kms| -> Box<dyn Raw> { Box::new(SqliteStore::open(&db, kms).unwrap()) };
        run("sqlite", &db.to_string_lossy(), open, scenario);
        let _ = std::fs::remove_file(&db);
    }
}

#[test]
fn a_whole_bank_retry_keeps_its_scope_on_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the whole-bank retry test") else {
        return;
    };
    let _guard = lock_pg_test();
    for scenario in SCENARIOS {
        let schema = ScopedSchema::new(&url);
        let open =
            |kms| -> Box<dyn Raw> { Box::new(PostgresStore::open(schema.url(), kms).unwrap()) };
        run("postgres", schema.url(), open, scenario);
    }
}
