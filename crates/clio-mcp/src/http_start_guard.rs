// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the startup admission decision of an MCP HTTP
//! listener: whether a bind may serve at all, given its credential source and
//! the operator's explicit opt-outs.
//!
//! ## Owns
//! - `bind_refusal`: the credential requirement and the non-loopback bind
//!   refusal, decided once before the accept loop starts
//! - `BindRefusal`: why a bind is refused, including the rule that a
//!   non-loopback bind with no credential needs both opt-outs
//! - `has_credential_source`: whether a configuration carries a credential at
//!   all, the notion `bind_refusal` and `serves_untrusted_network` read
//! - `serves_untrusted_network`: whether a served bind can vouch for a caller,
//!   the fact it passes to its handler
//!
//! ## Does not own
//! - Request authentication, which still governs every request whatever the
//!   start-time opt-outs (see `http_auth`)
//! - Binding the socket and reporting the refusal to the operator (see `http`)
//! - Origin validation and session lifecycle (see `http_guard`)
//!
//! ## Boundary
//!
//! Changes to what a bind requires before it serves, and to what makes a caller
//! local, should normally require changes here. Changes to how one request is
//! authorized should not.
//!
//! Keep this module focused on the start-time and trust-boundary decisions.

use crate::http::HttpConfig;

/// Whether this configuration carries a credential source for its requests.
///
/// The decision is [`crate::http_auth::CredentialStore::is_credential_source`]:
/// a supplied store is a source even with no record, so the start guard refuses
/// that bind.
#[must_use]
pub fn has_credential_source(cfg: &HttpConfig) -> bool {
    cfg.credentials
        .as_ref()
        .is_some_and(|s| s.is_credential_source())
}

/// Why a listener is refused before it serves, or `None` when it is admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindRefusal {
    /// A loopback bind with no credential and no `insecure_no_auth` opt-out.
    Loopback,
    /// A bind outside loopback with no credential, unless both opt-outs are set.
    NonLoopback,
}

/// The refusal for this configuration and bind kind, or `None` when admitted.
///
/// A non-loopback bind exposes the listener to every interface, so it needs
/// both opt-outs: `insecure_no_auth` alone is the loopback development answer
/// and must not silently widen a bind.
///
/// A supplied store that holds no record authorizes nobody, so serving it would
/// answer 401 to every request. The bind is refused instead, whatever the
/// opt-outs say, because the opt-outs are for serving without credentials rather
/// than for serving a store that can never match one.
#[must_use]
pub fn bind_refusal(cfg: &HttpConfig, loopback: bool) -> Option<BindRefusal> {
    if cfg
        .credentials
        .as_ref()
        .is_some_and(|store| store.is_empty())
    {
        return Some(if loopback {
            BindRefusal::Loopback
        } else {
            BindRefusal::NonLoopback
        });
    }
    if has_credential_source(cfg) {
        return None;
    }
    if loopback {
        return (!cfg.insecure_no_auth).then_some(BindRefusal::Loopback);
    }
    let opted_out = cfg.insecure_no_auth && cfg.insecure_bind_any;
    (!opted_out).then_some(BindRefusal::NonLoopback)
}

/// Whether a listener this configuration produces cannot vouch for its callers.
///
/// Only a credential vouches for a caller. A TCP peer address does not, on
/// loopback either: an SSH port forward, a `socat` relay, or any other local
/// process delivers a request to a loopback socket and adds no header that
/// would mark it. So a listener with no credential source, loopback or not, is
/// one where an unbound caller's declaration of an administrative actor is
/// worth nothing. The tools still serve under `--insecure-no-auth`; the
/// administrative verbs and the privileged actors need a credential.
#[must_use]
pub fn serves_untrusted_network(cfg: &HttpConfig) -> bool {
    !has_credential_source(cfg)
}

#[cfg(test)]
#[path = "http_start_guard_tests.rs"]
mod http_start_guard_tests;
