// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the bank-grant tests of the two erasure
//! tools: a bound credential may erase a subject only when its banks cover
//! every bank holding the subject, and every refusal of that kind is the same
//! answer, written before any request row.
//!
//! ## Owns
//! - The grant refusal on `erase_request` and `subject_request_retry`
//! - The one-answer check across absent, outside-grant, and shared subjects
//! - The local owner's erasure of a subject held in several banks
//! - The same erasure by a credential whose banks cover every holding bank
//! - A bank with a key of its own for the subject, which needs no grant
//!
//! ## Does not own
//! - The restart, partial-scope, and offline-peer scenarios
//!   (`subject_request_tools_scenario_tests`)
//! - The request sequencing or state machine (`clio-compliance`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! The erasing control shares `erase_journal_serial` because the confirmed
//! erasure writes the deployment-resolved erasure journal.

use super::subject_request_tools_scenario_tests::{add_pending_peer, call, state, store_item};
use super::subject_request_tools_tests::{erase_journal_serial, unique_subject};
use crate::erase_scope::{granted_erase_banks, holding_erasure_banks};
use crate::principal::Principal;
use crate::runtime::{McpState, StderrSinks};
use clio_compliance::EraseArgs;
use clio_store::{BankScopeStore, SubjectBankSlot, SubjectItemCount, SubjectItemStore};
use clio_types::{Actor, AmError, Bank, OpContext};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

const MINE: &str = "erase-grant-mine";
const OTHER: &str = "erase-grant-other";
/// A second bank outside the grant, so two seeds with the same text never meet
/// the duplicate check of one bank.
const THIRD: &str = "erase-grant-third";

fn bound(state: &McpState, actor: Actor) -> McpState {
    state.with_principal(Principal::new(
        "erase-grant-label".into(),
        actor,
        vec![MINE.into()],
    ))
}

fn erase(state: &McpState, subject: &str, request: &str) -> Value {
    call(
        state,
        "erase_request",
        json!({"bank": MINE, "subject_id": subject, "legal_basis": "GDPR_ART_17",
               "request_id": request, "confirm": true}),
    )
}

/// A credential bound to one bank cannot shred the key of a subject held in a
/// bank outside its grant, even when the confirmed request names that bank as
/// a peer, as a multi-host deployment records it.
#[test]
fn erase_grant_retry_refuses_a_subject_held_outside_the_grant() {
    let _serial = erase_journal_serial();
    let s = state();
    store_item(
        &s,
        "itm-erase-grant-other",
        "subject-erase-grant-other",
        OTHER,
    );
    let harness = bound(&s, Actor::Harness);
    let request = "req-erase-grant-retry";
    let started = call(
        &harness,
        "subject_request_start",
        json!({"bank": MINE, "kind": "erasure", "subject_id": "subject-erase-grant-other",
               "request_id": request}),
    );
    assert_eq!(started["ok"], json!(true), "{started}");
    add_pending_peer(&s, request, OTHER);

    let refused = call(
        &harness,
        "subject_request_retry",
        json!({"bank": MINE, "request_id": request, "subject_id": "subject-erase-grant-other",
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    );
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert_eq!(refused["code"], json!("forbidden"), "{refused}");
    assert!(
        !s.compliance
            .subject_dek_destroyed(OTHER, "subject-erase-grant-other")
            .unwrap(),
        "a refused erasure keeps the key of the bank outside the grant"
    );
    assert!(
        s.events.pending_actions().expect("pending").is_empty(),
        "a refused erasure writes no intent"
    );
}

/// A subject no bank holds, a subject only a bank outside the grant holds, and
/// a subject both banks hold get one byte-equal answer and leave no request
/// row, on both erasure tools.
#[test]
fn erase_grant_refusal_is_one_answer_with_no_request_row() {
    let _serial = erase_journal_serial();
    let s = state();
    store_item(
        &s,
        "itm-erase-grant-only-other",
        "subject-only-other",
        THIRD,
    );
    let harness = bound(&s, Actor::Harness);
    let subjects = ["subject-nowhere", "subject-only-other"];

    let mut answers = Vec::new();
    for (i, subject) in subjects.iter().enumerate() {
        let request = format!("req-erase-grant-one-{i}");
        answers.push(erase(&harness, subject, &request));
        assert!(
            s.durable.load(&request).expect("load request").is_none(),
            "a refused erasure of {subject} opens no request"
        );
        let retry_request = format!("req-erase-grant-retry-{i}");
        let started = call(
            &harness,
            "subject_request_start",
            json!({"bank": MINE, "kind": "erasure", "subject_id": subject,
                   "request_id": retry_request}),
        );
        assert_eq!(started["ok"], json!(true), "{started}");
        answers.push(call(
            &harness,
            "subject_request_retry",
            json!({"bank": MINE, "request_id": retry_request, "subject_id": subject,
                   "legal_basis": "GDPR_ART_17", "confirm": true}),
        ));
    }
    assert_eq!(answers[0]["code"], json!("forbidden"), "{}", answers[0]);
    for answer in &answers {
        assert_eq!(
            answer.to_string(),
            answers[0].to_string(),
            "every refusal is the same answer"
        );
    }
    assert!(
        !s.compliance
            .subject_dek_destroyed(THIRD, "subject-only-other")
            .unwrap(),
        "a refused erasure keeps the key"
    );
}

/// An agent credential gets the one fixed actor refusal whether or not a bank
/// outside its grant holds the subject.
#[test]
fn erase_grant_agent_refusal_does_not_depend_on_other_banks() {
    let _serial = erase_journal_serial();
    let s = state();
    store_item(&s, "itm-erase-grant-agent", "subject-agent-other", OTHER);
    let agent = bound(&s, Actor::Agent);
    let absent = erase(&agent, "subject-agent-nowhere", "req-erase-grant-agent-a");
    let held = erase(&agent, "subject-agent-other", "req-erase-grant-agent-b");
    assert_eq!(absent["code"], json!("forbidden"), "{absent}");
    assert_eq!(absent.to_string(), held.to_string());
}

/// Control: a subject only the granted bank holds still erases.
#[test]
fn erase_grant_allows_a_subject_held_only_in_the_grant() {
    let _serial = erase_journal_serial();
    let s = state();
    let subject = &unique_subject("subject-only-mine");
    store_item(&s, "itm-erase-grant-mine", subject, MINE);
    let harness = bound(&s, Actor::Harness);
    let erased = erase(&harness, subject, "req-erase-grant-mine");
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert!(s.compliance.subject_dek_destroyed(MINE, subject).unwrap());
}

/// Whether the stored item still reads back with its gist.
fn gist_readable(s: &McpState, bank: &str, id: &str) -> bool {
    let got = call(s, "get", json!({"bank": bank, "item_id": id}));
    got.to_string().contains("\"gist\":\"g\"")
}

/// Assert the subject's key is gone and no item of it still reads back.
fn assert_owner_erased(s: &McpState, subject: &str, items: [(&str, &str); 2]) {
    assert!(s.compliance.subject_dek_destroyed(MINE, subject).unwrap());
    for (bank, id) in items {
        assert!(!gist_readable(s, bank, id), "{bank}/{id} still reads back");
    }
}

/// The local owner (no credential) erases a subject two banks hold: the
/// erasure covers both banks instead of refusing the second one.
#[test]
fn owner_erase_covers_every_bank_holding_the_subject() {
    let _serial = erase_journal_serial();
    let s = state();
    let subject = &unique_subject("subject-owner-erase");
    store_item(&s, "itm-owner-erase-mine", subject, MINE);
    store_item(&s, "itm-owner-erase-other", subject, OTHER);
    assert!(gist_readable(&s, OTHER, "itm-owner-erase-other"));
    let erased = erase(&s, subject, "req-owner-erase");
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_owner_erased(
        &s,
        subject,
        [
            (MINE, "itm-owner-erase-mine"),
            (OTHER, "itm-owner-erase-other"),
        ],
    );
}

/// The same holds for a request the local owner starts and then retries.
#[test]
fn owner_retry_covers_every_bank_holding_the_subject() {
    let _serial = erase_journal_serial();
    let s = state();
    let subject = &unique_subject("subject-owner-retry");
    store_item(&s, "itm-owner-retry-mine", subject, MINE);
    store_item(&s, "itm-owner-retry-other", subject, OTHER);
    let request = "req-owner-retry";
    let started = call(
        &s,
        "subject_request_start",
        json!({"bank": MINE, "kind": "erasure", "subject_id": subject,
               "request_id": request}),
    );
    assert_eq!(started["ok"], json!(true), "{started}");
    let retried = call(
        &s,
        "subject_request_retry",
        json!({"bank": MINE, "request_id": request, "subject_id": subject,
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    );
    assert_eq!(retried["ok"], json!(true), "{retried}");
    assert_owner_erased(
        &s,
        subject,
        [
            (MINE, "itm-owner-retry-mine"),
            (OTHER, "itm-owner-retry-other"),
        ],
    );
}

/// A harness credential bound to both banks, so its grant covers a subject
/// held in both.
fn covering(state: &McpState) -> McpState {
    state.with_principal(Principal::new(
        "erase-grant-covering".into(),
        Actor::Harness,
        vec![MINE.into(), OTHER.into()],
    ))
}

/// A credential whose banks cover every bank holding the subject erases it in
/// all of them instead of refusing the second bank.
#[test]
fn covering_credential_erase_covers_every_bank_holding_the_subject() {
    let _serial = erase_journal_serial();
    let s = state();
    let subject = &unique_subject("subject-cover-erase");
    store_item(&s, "itm-cover-erase-mine", subject, MINE);
    store_item(&s, "itm-cover-erase-other", subject, OTHER);
    let erased = erase(&covering(&s), subject, "req-cover-erase");
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_owner_erased(
        &s,
        subject,
        [
            (MINE, "itm-cover-erase-mine"),
            (OTHER, "itm-cover-erase-other"),
        ],
    );
}

/// The same holds for a request the covering credential starts and retries.
#[test]
fn covering_credential_retry_covers_every_bank_holding_the_subject() {
    let _serial = erase_journal_serial();
    let s = state();
    let subject = &unique_subject("subject-cover-retry");
    store_item(&s, "itm-cover-retry-mine", subject, MINE);
    store_item(&s, "itm-cover-retry-other", subject, OTHER);
    let harness = covering(&s);
    let request = "req-cover-retry";
    let started = call(
        &harness,
        "subject_request_start",
        json!({"bank": MINE, "kind": "erasure", "subject_id": subject,
               "request_id": request}),
    );
    assert_eq!(started["ok"], json!(true), "{started}");
    let retried = call(
        &harness,
        "subject_request_retry",
        json!({"bank": MINE, "request_id": request, "subject_id": subject,
               "legal_basis": "GDPR_ART_17", "confirm": true}),
    );
    assert_eq!(retried["ok"], json!(true), "{retried}");
    assert_owner_erased(
        &s,
        subject,
        [
            (MINE, "itm-cover-retry-mine"),
            (OTHER, "itm-cover-retry-other"),
        ],
    );
}

/// A store in which every bank holds the subject under a key of its own.
struct OwnKeys;

impl SubjectItemStore for OwnKeys {
    fn subject_item_counts(
        &self,
        _bank_id: &str,
        _limit: usize,
        _offset: usize,
    ) -> Result<(Vec<SubjectItemCount>, usize), AmError> {
        unreachable!("an erasure counts no items")
    }
}

impl BankScopeStore for OwnKeys {
    fn erase_bank_set(&self, bank_id: &str, _subject_id: &str) -> Result<Vec<String>, AmError> {
        Ok(vec![bank_id.into()])
    }

    fn subject_bank_set(&self, bank_id: &str, _subject_id: &str) -> Result<Vec<String>, AmError> {
        Ok(vec![bank_id.into()])
    }

    fn subject_bank_slots(&self, _subject_id: &str) -> Result<Vec<SubjectBankSlot>, AmError> {
        let own = |bank: &str| SubjectBankSlot {
            bank_id: bank.into(),
            slot: format!("own-{bank}"),
        };
        Ok(vec![own(MINE), own(OTHER)])
    }
}

/// The grant is checked against the banks on the key the request bank uses, so
/// a bank outside the grant with a key of its own does not refuse the erasure.
#[test]
fn erase_grant_needs_only_the_banks_on_the_same_key() {
    let mut s = bound(&state(), Actor::Harness);
    s.bank_scope = Arc::new(OwnKeys);
    let ctx = OpContext::new(Bank::new(MINE), Actor::Harness);
    let args = EraseArgs {
        store: &*s.compliance,
        journal_path: Path::new("unused"),
        maint: None,
        ctx: &ctx,
        subject_id: "subject",
        legal_basis: "GDPR_ART_17",
        request_id: "request",
        reason_code: None,
        confirm: true,
        allow_unknown_subject: false,
        salt: &rand::random::<[u8; 32]>(),
        timestamp: "2026-01-01T00:00:00Z",
        sink: &StderrSinks,
    };
    assert_eq!(granted_erase_banks(&s, &args).unwrap(), [MINE]);
    let mut peers = BTreeSet::new();
    holding_erasure_banks(&s, &ctx, "subject", &mut peers).unwrap();
    assert_eq!(peers, BTreeSet::new());
}
