// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for fetching one provider page: choosing the
//! plain or the public-only fetch for the host, and retrying a transient
//! failure.
//!
//! ## Owns
//! - The fetch choice, the timeout and the retry rule
//!
//! ## Does not own
//! - Which hosts are allowed or operator-named (`provider_destination`)
//! - The HTTP transport (`clio-index`)
//!
//! ## Boundary
//!
//! Changes to how a provider page is fetched or retried belong here.
//!
//! Keep this module focused on one page fetch.

use std::time::Duration;

use clio_types::AmError;
use serde_json::Value;

use crate::runtime::McpState;

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// GET one provider page, retrying a transient failure. A host an MCP caller
/// allowlisted is fetched with `get_json_public`, which refuses a non-public
/// resolved address.
pub(crate) fn fetch_with_retry(
    state: &McpState,
    url: &str,
    auth_header: Option<&str>,
) -> Result<Value, AmError> {
    let get = if crate::provider_destination::mcp_added_host(state, url) {
        clio_index::get_json_public
    } else {
        clio_index::get_json
    };
    let mut attempts = 0u64;
    loop {
        attempts += 1;
        match get(url, HTTP_TIMEOUT, auth_header) {
            Ok(val) => return Ok(val),
            Err(err) if attempts < 3 && is_retryable_error(&err) => {
                std::thread::sleep(Duration::from_millis(50 * attempts));
            }
            Err(err) => return Err(err),
        }
    }
}

fn is_retryable_error(err: &AmError) -> bool {
    let text = err.to_string();
    text.contains("HTTP 429")
        || text.contains("HTTP 503")
        || text.contains("sidecar unreachable")
        || text.contains("timed out")
        || text.contains("connect failed")
}

#[cfg(test)]
#[path = "provider_http_tests.rs"]
mod provider_http_tests;
