// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the destination rule of the sync transfer tools: a caller
//! who is not an administrator may make the server connect only to a remote the
//! operator listed, and the refusal comes before any key read or connection.
//!
//! ## Owns
//! - The refusal of an unlisted remote for an agent credential
//! - The listed remote, the administrator, and the local process owner passing
//!   the rule
//!
//! ## Does not own
//! - The bank grant (`sync_transfer_grant_tests`) and the transfer run
//!   (`sync_transfer_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::transfer_with;
use crate::principal::Principal;
use crate::runtime::{McpOpenOptions, McpState};
use clio_types::{Actor, ErrorCode};
use serde_json::json;
use std::sync::Arc;

/// An internal port the server must not be made to probe. Nothing listens on
/// port 1, so a rule that let it through would fail later with a connect error
/// or the missing-key refusal, never with the rule's own words.
const INTERNAL: &str = "127.0.0.1:1";

/// One state whose operator list names `remotes`.
fn state_listing(remotes: &[&str]) -> Arc<McpState> {
    McpState::open_with_effective(
        &McpOpenOptions {
            backend: "sqlite".into(),
            database_url: "sqlite::memory:".into(),
            default_bank: "bank-mcp".into(),
            default_actor: Actor::Agent,
            shared_bank_enabled: false,
            kms_path: None,
        },
        &json!({ "mcp": { "tool_profile": "all" }, "sync": { "allow_remotes": remotes } }),
    )
    .expect("mcp state")
}

/// The same state bound to a credential of `actor` over `bank-mcp`.
fn bound(remotes: &[&str], actor: Actor) -> McpState {
    state_listing(remotes).with_principal(Principal::new(
        "sync-runner".into(),
        actor,
        vec!["bank-mcp".into()],
    ))
}

#[test]
fn an_agent_credential_may_not_name_an_unlisted_remote() {
    for mode in ["push", "pull"] {
        let st = bound(&[], Actor::Agent);
        let err = transfer_with(
            &st,
            &json!({ "remote": INTERNAL, "token": "t" }),
            mode,
            &|_| None,
        )
        .expect_err("an unlisted remote is refused");
        assert_eq!(err.code, ErrorCode::Forbidden, "{mode}: {err:?}");
        assert!(
            err.message.contains("sync.allow_remotes"),
            "{mode}: {err:?}"
        );
    }
}

#[test]
fn a_listed_remote_passes_the_rule() {
    let st = bound(&[" 127.0.0.1:1 "], Actor::Agent);
    let err = transfer_with(&st, &json!({ "remote": INTERNAL }), "push", &|_| None)
        .expect_err("no key is recorded, so the run stops at custody");
    assert!(!err.message.contains("sync.allow_remotes"), "{err:?}");
    let other = bound(&["127.0.0.1:2"], Actor::Agent);
    let err = transfer_with(&other, &json!({ "remote": INTERNAL }), "push", &|_| None)
        .expect_err("a neighbour port is not listed");
    assert!(err.message.contains("sync.allow_remotes"), "{err:?}");
}

/// The TLS form of a listed peer is that peer; the plain form of a TLS entry
/// is not admitted.
#[test]
fn a_listed_host_port_admits_its_tls_form_and_not_the_reverse() {
    let forbidden = |listed: &str, remote: &str| {
        let st = bound(&[listed], Actor::Agent);
        transfer_with(&st, &json!({ "remote": remote }), "push", &|_| None)
            .expect_err("no key is recorded, so the run stops at custody at the latest")
            .message
            .contains("sync.allow_remotes")
    };
    assert!(!forbidden("127.0.0.1:1", "https://127.0.0.1:1"));
    assert!(!forbidden("https://127.0.0.1:1", "https://127.0.0.1:1"));
    assert!(forbidden("https://127.0.0.1:1", "127.0.0.1:1"));
    assert!(forbidden("127.0.0.1:1", "https://127.0.0.1:2"));
}

#[test]
fn an_administrator_and_the_local_owner_may_name_any_remote() {
    let admin = bound(&[], Actor::Harness);
    let local = state_listing(&[]).as_ref().clone();
    for st in [admin, local] {
        let err = transfer_with(&st, &json!({ "remote": INTERNAL }), "push", &|_| None)
            .expect_err("no key is recorded, so the run stops at custody");
        assert!(!err.message.contains("sync.allow_remotes"), "{err:?}");
    }
}

#[test]
fn an_unauthenticated_network_caller_may_not_name_an_unlisted_remote() {
    let mut st = state_listing(&[]).as_ref().clone();
    st.mark_network_untrusted();
    let err = transfer_with(&st, &json!({ "remote": INTERNAL }), "push", &|_| None)
        .expect_err("an unbound network caller is not the process owner");
    assert!(err.message.contains("sync.allow_remotes"), "{err:?}");
}
