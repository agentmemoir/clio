// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the agent behind `get_json_public`: a name
//! resolver that refuses a host when any address it resolves to is
//! non-public, so the connection goes only to the addresses that were judged.
//!
//! ## Owns
//! - `PublicOnlyResolver` and the agent built on it
//! - The refusal error and its mapping onto `ErrorCode::Forbidden`
//!
//! ## Does not own
//! - Address classification (`clio_types::net::is_denied_destination`)
//! - The request, the response cap and the other error mapping (`http`)
//!
//! ## Boundary
//!
//! Changes to how a public-only fetch judges resolved addresses should
//! normally require changes here. Changes to the request itself should not.

use clio_types::{AmError, ErrorCode, is_denied_destination};
use std::net::IpAddr;
use ureq::config::{Config, ConfigBuilder};
use ureq::http::Uri;
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// A resolved address the public-only resolver refused.
#[derive(Debug)]
struct DeniedAddress(IpAddr);

impl std::fmt::Display for DeniedAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the host resolves to non-public address {}", self.0)
    }
}

impl std::error::Error for DeniedAddress {}

/// The default resolver, refusing the host when any resolved address is
/// non-public. Every address is judged, not only the first, because the
/// connection may try any of them.
#[derive(Debug, Default)]
struct PublicOnlyResolver(DefaultResolver);

impl Resolver for PublicOnlyResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = self.0.resolve(uri, config, timeout)?;
        if let Some(denied) = addrs.iter().find(|addr| is_denied_destination(addr.ip())) {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                DeniedAddress(denied.ip()),
            )));
        }
        Ok(addrs)
    }
}

/// A one-shot agent whose resolver refuses a non-public address.
///
/// It takes no proxy, from the environment or elsewhere: a proxy resolves the
/// target name itself, so the address would never be judged.
pub(super) fn public_agent(config: ConfigBuilder<AgentScope>) -> ureq::Agent {
    ureq::Agent::with_parts(
        config.proxy(None).build(),
        DefaultConnector::default(),
        PublicOnlyResolver::default(),
    )
}

/// The refusal for an error the public-only resolver raised, or `None`.
pub(super) fn denied_address(err: &ureq::Error) -> Option<AmError> {
    let ureq::Error::Io(io) = err else {
        return None;
    };
    let denied = io.get_ref()?.downcast_ref::<DeniedAddress>()?;
    Some(AmError::new(
        ErrorCode::Forbidden,
        format!("request refused: {denied}"),
    ))
}

#[cfg(test)]
#[path = "http_public_tests.rs"]
mod http_public_tests;
