// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the gates one Streamable HTTP request passes
//! on its head alone, before the server reads a single body byte.
//!
//! ## Owns
//! - The gate order: verb, Origin, Host, failed-attempt lockout, credential,
//!   path, and media types
//! - The 429 answer a locked-out peer receives
//! - Which peer addresses many clients share (`shared_address`), read by the
//!   lockout here and by the per-address connection cap
//!
//! ## Does not own
//! - Reading the head and the body (see `http_read`)
//! - Origin and Host policy (see `http_guard`), credential resolution (see
//!   `http_auth`), and failed-attempt accounting (see `http_auth_throttle`)
//! - Dispatching the admitted body (see `http_post`)
//!
//! ## Boundary
//!
//! Changes to which gates a request passes before its body is read, or their
//! order, should normally require changes here. Changes to one gate's policy
//! should not.
//!
//! Keep this module focused on the head-stage gate sequence.

use crate::http::HttpConfig;
use crate::http_auth::{AuthOutcome, authorize_request};
use crate::http_auth_throttle::AuthThrottle;
use crate::http_guard::{check_host, check_origin};
use crate::http_post::{PostBody, PostResponse};
use crate::http_read::HttpRequest;
use std::net::IpAddr;
use std::time::Instant;

/// What one listener's gates read besides the request head.
pub(crate) struct Gate<'a> {
    pub(crate) cfg: &'a HttpConfig,
    /// Whether the listener is bound to a loopback address.
    pub(crate) loopback: bool,
    pub(crate) throttle: &'a AuthThrottle,
}

impl Gate<'_> {
    /// The principal of an admitted head, or the answer that refuses it.
    ///
    /// Every gate reads only the head, so a refused request never makes the
    /// server buffer its body: a peer with no credential cannot hold a body's
    /// worth of memory per connection. Origin and Host run before the
    /// credential, so a request from an unapproved site never reaches the
    /// credential comparison at all.
    ///
    /// # Errors
    /// The refusal response: 405 for a verb, 400 or 403 for Origin and Host,
    /// 429 for a locked-out peer, 401 for a credential, 404 for a path, 406
    /// and 415 for media types.
    pub(crate) fn admit(
        &self,
        req: &HttpRequest,
        peer: IpAddr,
        now: Instant,
    ) -> Result<AuthOutcome, PostResponse> {
        // One verb is served. A `GET` is refused with the same 405 as any other
        // verb: every answer belongs to a POST, so there is nothing for a `GET`
        // to open.
        if let Some(refusal) = crate::method_guard::refuse(&req.method) {
            let extra = refusal
                .headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            return Err((
                refusal.status,
                PostBody::Buffered(refusal.body.to_owned()),
                extra,
            ));
        }
        if let Some(status) = check_origin(self.cfg, req) {
            return Err(empty(status));
        }
        if let Some(status) = check_host(self.cfg, req, self.loopback) {
            return Err(empty(status));
        }
        let principal = self.authorize(req, peer, now)?;
        if req.path != "/mcp" {
            return Err(empty(404));
        }
        let accepts = req
            .get("accept")
            .map_or_else(String::new, str::to_ascii_lowercase);
        if !accepts_json(&accepts) {
            return Err(empty(406));
        }
        let content_type = req
            .get("content-type")
            .unwrap_or("application/json")
            .to_ascii_lowercase();
        if !content_type.starts_with("application/json") {
            return Err(empty(415));
        }
        Ok(principal)
    }

    /// The credential gate under the failed-attempt lockout. A listener with no
    /// credential store has nothing to guess, so it counts nothing, and neither
    /// does a loopback peer or a peer the operator named as a trusted proxy.
    fn authorize(
        &self,
        req: &HttpRequest,
        peer: IpAddr,
        now: Instant,
    ) -> Result<AuthOutcome, PostResponse> {
        let store = self.cfg.credentials.as_deref();
        // Every client of a reverse proxy or port forward on this machine
        // shares one loopback address, so ten bad tokens from one of them
        // would lock all of them out. Tokens are high-entropy, so a loopback
        // peer is not counted. A proxy or NAT on another host is one address
        // for all its clients in the same way, so an address the operator
        // names as a trusted proxy is not counted either.
        if store.is_none() || shared_address(peer, &self.cfg.trusted_proxies) {
            return authorize_request(store, req.get("authorization")).map_err(empty);
        }
        // One check at a time, from the lockout test to the count, so
        // concurrent guesses cannot all pass the test before one is counted.
        let _turn = self.throttle.turn();
        if let Err(wait) = self.throttle.check(peer, now) {
            return Err((
                429,
                PostBody::Buffered(String::new()),
                vec![("Retry-After".to_owned(), wait.to_string())],
            ));
        }
        match authorize_request(store, req.get("authorization")) {
            Ok(outcome) => {
                if matches!(outcome, AuthOutcome::Bound(_)) {
                    self.throttle.record_success(peer);
                }
                Ok(outcome)
            }
            Err(status) => {
                self.throttle.record_failure(peer, now);
                Err(empty(status))
            }
        }
    }
}

/// Whether many clients may share this peer address, so a limit counted per
/// address would land on all of them: a loopback peer (a reverse proxy or port
/// forward on this machine) or an address the operator names as a trusted
/// proxy, in either spelling.
pub(crate) fn shared_address(peer: IpAddr, trusted_proxies: &[IpAddr]) -> bool {
    let canonical = peer.to_canonical();
    canonical.is_loopback()
        || trusted_proxies
            .iter()
            .any(|proxy| proxy.to_canonical() == canonical)
}

/// A refusal with no body and no extra header.
fn empty(status: u16) -> PostResponse {
    (status, PostBody::Buffered(String::new()), vec![])
}

/// Whether an `Accept` header admits a JSON answer.
fn accepts_json(accept: &str) -> bool {
    accept.is_empty()
        || accept.contains("application/json")
        || accept.contains("*/*")
        || accept.contains("text/event-stream")
}

#[cfg(test)]
#[path = "http_gate_tests.rs"]
mod http_gate_tests;
