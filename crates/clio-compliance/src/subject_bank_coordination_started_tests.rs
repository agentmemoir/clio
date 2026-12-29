// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which erasures of a request count as started.
//!
//! ## Owns
//! - A whole-bank request, whose intent names its subject by a hash
//! - A subject request, whose record names the subject
//!
//! ## Does not own
//! - The check of a caller's grant on the banks returned (`clio-mcp`)
//! - The refusal of a changed bank set (`subject_bank_coordination_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a retry sees another bank set than its first run.
//!
//! Test-only. Never compiled into production builds.

use crate::erase::EraseVecSink;
use crate::erasure_retry::{erasure_action_id, intent_scope};
use crate::subject_bank_coordination::started_erase_banks;
use crate::subject_request::{RequestKind, RequestScope, RequestState};
use crate::subject_request_service_fixtures::{
    NOW, ctx, env, persist, record, retry_args, scope, store,
};
use clio_store::{LocalEventIntent, LocalEventStore, SqliteStore};
use std::path::Path;

const REQUEST: &str = "req-started";
// A fresh salt per process: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(rand::random);

/// The banks of `REQUEST` for an erasure of `subject` asked for in `bank`.
fn started(store: &SqliteStore, bank: &str, subject: &str) -> Option<Vec<String>> {
    let (ctx, sink) = (ctx(bank), EraseVecSink::default());
    let journal = Path::new("unused");
    let args = retry_args(store, &ctx, &sink, journal, REQUEST, subject, &SALT[..]);
    started_erase_banks(&env(store), &args).expect("started banks")
}

/// Store `REQUEST` over `scope` with the peer bank `bank-b`, without an intent.
fn confirm(store: &SqliteStore, kind: RequestKind, scope: &RequestScope) {
    let mut confirmed = record(REQUEST, RequestState::InProgress);
    confirmed.kind = kind;
    confirmed.scope = scope.clone();
    confirmed.peer_banks.insert("bank-b".to_owned());
    persist(store, &confirmed);
}

/// Record the intent an erasure of `subject-1` writes for a request over `scope`.
fn start(store: &SqliteStore, scope: &RequestScope) {
    let (ctx, sink) = (ctx("bank-a"), EraseVecSink::default());
    let journal = Path::new("unused");
    let args = retry_args(store, &ctx, &sink, journal, REQUEST, "subject-1", &SALT[..]);
    store
        .record_intent(&LocalEventIntent {
            action_id: &erasure_action_id(REQUEST),
            actor: "harness",
            scope: &intent_scope(scope, &args),
            kind: "erasure",
            event_time: NOW,
        })
        .expect("intent");
}

/// A request over a bank, and one over a subject, both start with the intent of their
/// subject, and cover their confirmed banks for that subject and that bank alone.
#[test]
fn a_started_erasure_covers_its_confirmed_banks_for_its_subject_alone() {
    let whole_bank = RequestScope::Bank {
        bank_id: "bank-a".to_owned(),
    };
    for scope in [whole_bank, scope()] {
        let store = self::store();
        assert_eq!(started(&store, "bank-a", "subject-1"), None, "{scope:?}");
        confirm(&store, RequestKind::Erasure, &scope);
        assert_eq!(started(&store, "bank-a", "subject-1"), None, "{scope:?}");
        start(&store, &scope);
        let banks = Some(vec!["bank-a".to_owned(), "bank-b".to_owned()]);
        assert_eq!(started(&store, "bank-a", "subject-1"), banks, "{scope:?}");
        assert_eq!(started(&store, "bank-a", "subject-2"), None, "{scope:?}");
        assert_eq!(started(&store, "bank-b", "subject-1"), None, "{scope:?}");

        let copied = self::store();
        confirm(&copied, RequestKind::Copy, &scope);
        start(&copied, &scope);
        assert_eq!(started(&copied, "bank-a", "subject-1"), None, "{scope:?}");
    }
}
