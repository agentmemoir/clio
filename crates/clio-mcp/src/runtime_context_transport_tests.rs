// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the actor rule of the per-call context helpers on a
//! listener that cannot vouch for its caller: which caller-declared actors such
//! a listener honours, and that a trusted one keeps honouring all of them.
//!
//! ## Owns
//! - `resolve_ctx` and `resolve_actor` on an untrusted state, for every actor
//!   value and for an absent declaration
//! - The assertion that the refusal is an authorization error rather than a
//!   panic, and that an `agent` declaration still resolves
//! - The sync and known-bank gates and the sync settings the same helpers
//!   read, on unbound and bound states
//!
//! ## Does not own
//! - The bound-versus-local label rule (see `runtime_context_tests`)
//! - The administrative gate on the same fact (see `runtime_transport_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the unbound actor rule changes; they never change it.

use super::*;
use crate::runtime::McpOpenOptions;
use serde_json::json;

/// One in-memory state; each test builds its own, so no test depends on another.
fn state() -> Arc<McpState> {
    McpState::open_with_effective(&McpOpenOptions::default(), &json!({})).expect("state")
}

/// The same state as a listener reachable off this machine serves it.
fn untrusted() -> McpState {
    let mut state = state().as_ref().clone();
    state.mark_network_untrusted();
    state
}

/// A privileged declaration is not honoured where nobody can be shown to be the
/// process owner.
#[test]
fn an_untrusted_listener_refuses_a_privileged_actor() {
    for actor in ["harness", "system"] {
        let ctx = untrusted()
            .resolve_ctx(&json!({"bank": "default", "actor": actor}))
            .expect_err("an unauthenticated off-machine listener refuses this");
        assert_eq!(ctx.code, ErrorCode::Forbidden, "{actor}: {}", ctx.message);
        assert!(ctx.message.contains("unauthenticated"), "{}", ctx.message);

        let resolved = untrusted().resolve_actor(&json!({"actor": actor}));
        let err = resolved.expect_err("the actor-only path refuses it too");
        assert_eq!(err.code, ErrorCode::Forbidden, "{actor}: {}", err.message);
    }
}

/// An `agent` declaration carries no administrative reach and raises no
/// provenance, so the same listener honours it exactly as a local one does.
#[test]
fn an_untrusted_listener_still_takes_an_agent_actor() {
    let ctx = untrusted()
        .resolve_ctx(&json!({"bank": "default", "actor": "agent"}))
        .expect("an agent declaration is honoured");
    assert_eq!(ctx.actor, Actor::Agent);
    let (resolved, label) = untrusted()
        .resolve_actor(&json!({"actor": "agent"}))
        .expect("the actor-only path honours it too");
    assert_eq!(resolved, Actor::Agent);
    assert!(label.is_none(), "an unbound state carries no label");
}

/// A `user` declaration raises the provenance a write may record to
/// `user_stated`, so a listener that cannot vouch for its caller refuses it
/// on both unbound paths.
#[test]
fn an_untrusted_listener_refuses_a_declared_user() {
    let err = untrusted()
        .resolve_ctx(&json!({"bank": "default", "actor": "user"}))
        .expect_err("an unauthenticated off-machine listener refuses a declared user");
    assert_eq!(err.code, ErrorCode::Forbidden, "{}", err.message);
    assert!(err.message.contains("unauthenticated"), "{}", err.message);
    let err = untrusted()
        .resolve_actor(&json!({"actor": "user"}))
        .expect_err("the actor-only path refuses it too");
    assert_eq!(err.code, ErrorCode::Forbidden, "{}", err.message);
}

/// The refusal holds at the write path: a `user_stated` claim from a declared
/// user on an untrusted listener stores nothing.
#[test]
fn an_untrusted_listener_stores_no_user_stated_claim_from_a_declared_user() {
    let state = untrusted();
    let proposition = "the build server is in rack seven";
    let out = crate::write_tools::dispatch(
        &state,
        "belief_observe",
        &json!({
            "bank": "default",
            "actor": "user",
            "subject_id": "subj-u",
            "proposition": proposition,
            "confidence": 0.7,
            "evidence_ref": "ev-1",
            "source_type": "user_stated"
        }),
    );
    assert_eq!(out["ok"], json!(false), "{out}");
    assert_eq!(out["code"], json!("forbidden"), "{out}");
    let stored = state
        .belief
        .find_belief_by_proposition("default", &clio_types::proposition_key(proposition))
        .expect("read");
    assert!(stored.is_none(), "nothing may be stored: {stored:?}");
}

/// The sync bank gate refuses what no sync run may touch and admits the rest.
#[test]
fn the_sync_bank_gate_refuses_an_empty_an_unshared_and_an_unlisted_bank() {
    let local = state();
    let code = |r: Result<(), AmError>| r.expect_err("refused").code;
    assert_eq!(code(local.require_sync_bank("")), ErrorCode::MissingBank);
    assert_eq!(
        code(local.require_sync_bank("shared")),
        ErrorCode::Forbidden
    );
    local
        .require_sync_bank("anywhere")
        .expect("an unbound caller already holds the store");
    let bound = state().with_principal(crate::principal::Principal::new(
        "token-a".to_owned(),
        Actor::Agent,
        vec!["bank-a".to_owned()],
    ));
    bound.require_sync_bank("bank-a").expect("a listed bank");
    assert_eq!(
        code(bound.require_sync_bank("bank-b")),
        ErrorCode::Forbidden
    );
}

/// A bank-scoped read names the default bank or one the store holds.
#[test]
fn a_known_bank_is_the_default_or_one_the_store_holds() {
    let s = state();
    s.require_known_bank("default")
        .expect("the default bank is known");
    let err = s.require_known_bank("never-used").expect_err("unknown");
    assert_eq!(err.code, ErrorCode::NotFound, "{}", err.message);
}

/// The sync settings deny by default and follow the effective config.
#[test]
fn the_sync_settings_default_closed_and_read_the_effective_config() {
    let s = state();
    assert!(!s.sync_trust_erasure_carriers());
    assert_eq!(
        s.sync_max_envelope_skew_secs(),
        clio_sync::ENVELOPE_SKEW_DEFAULT_SECS
    );
    let mut runtime = clio_config::Runtime::with_env(&|_| None);
    let document = json!({"sync": {"trust_erasure_carriers": true, "max_envelope_skew_secs": 0}});
    runtime
        .load_file_json(&document.to_string())
        .expect("config");
    let s = McpState::open_with_runtime(&McpOpenOptions::default(), runtime).expect("state");
    assert!(s.sync_trust_erasure_carriers());
    assert_eq!(s.sync_max_envelope_skew_secs(), 0);
}

/// A request that declares nothing uses the session default, so there is no
/// declaration to judge.
#[test]
fn an_untrusted_listener_resolves_an_absent_actor_to_the_default() {
    let ctx = untrusted()
        .resolve_ctx(&json!({"bank": "default"}))
        .expect("an absent declaration resolves");
    assert_eq!(ctx.actor, Actor::Agent, "the default actor resolves");
    let (resolved, _) = untrusted()
        .resolve_actor(&json!({}))
        .expect("the actor-only path resolves it too");
    assert_eq!(resolved, Actor::Agent);
}

/// The trusted listener keeps the old contract on both paths: a local process
/// owner may declare either administrative actor.
#[test]
fn a_trusted_listener_still_takes_a_privileged_actor() {
    for actor in [Actor::Harness, Actor::System] {
        let ctx = state()
            .resolve_ctx(&json!({"bank": "default", "actor": actor.as_str()}))
            .expect("a local transport honours the declaration");
        assert_eq!(ctx.actor, actor);
        let (resolved, _) = state()
            .resolve_actor(&json!({"actor": actor.as_str()}))
            .expect("the actor-only path honours it");
        assert_eq!(resolved, actor);
    }
}

/// An unknown actor value is still the argument error it always was: the
/// transport rule does not turn a typo into an authorization verdict.
#[test]
fn an_unknown_actor_value_stays_an_argument_error_on_both_transports() {
    for state in [state(), Arc::new(untrusted())] {
        let err = state
            .resolve_ctx(&json!({"bank": "default", "actor": "robot"}))
            .expect_err("an unknown actor is refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    }
}
