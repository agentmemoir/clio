// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the `clio mcp http` `--trusted-proxy`
//! flag: the peer addresses the failed-credential lockout does not count.
//!
//! ## Owns
//! - `trusted_proxies`: the parse of the flag's comma-separated addresses and
//!   the refusal of a value that is not one
//!
//! ## Does not own
//! - The lockout itself and how it reads the list (see `clio-mcp`'s
//!   `http_gate` and `http_auth_throttle`)
//! - The `clio mcp http` handler and its other flags (see `mcp_cli`)
//!
//! ## Boundary
//!
//! Changes to how `--trusted-proxy` is spelled or refused should normally
//! require changes here. Changes to what the lockout counts should not.
//!
//! Keep this module focused on one flag's parse.

use crate::cli_error::CliError;
use std::net::IpAddr;

/// The addresses `--trusted-proxy` names, in canonical form.
///
/// The value is a comma-separated list of IP addresses, such as a reverse
/// proxy or a NAT that many clients share. An empty list when the flag is
/// absent. An entry that is not an IP address refuses the start with a usage
/// error, so a typo never leaves the operator believing an address is exempt.
///
/// # Errors
/// A usage error naming the first entry that does not parse as an IP address.
pub(crate) fn trusted_proxies(
    flags: &std::collections::HashMap<String, String>,
) -> Result<Vec<IpAddr>, CliError> {
    let Some(value) = flags.get("trusted-proxy") else {
        return Ok(Vec::new());
    };
    value
        .split(',')
        .map(str::trim)
        .map(|entry| {
            entry
                .parse::<IpAddr>()
                .map(|ip| ip.to_canonical())
                .map_err(|_| {
                    CliError::usage_hint(
                        format!("--trusted-proxy entry `{entry}` is not an IP address"),
                        "name each proxy by its IP address, separated by commas, such as --trusted-proxy 192.0.2.10,2001:db8::1",
                    )
                })
        })
        .collect()
}

#[cfg(test)]
#[path = "mcp_cli_trusted_proxy_tests.rs"]
mod trusted_proxy_tests;
