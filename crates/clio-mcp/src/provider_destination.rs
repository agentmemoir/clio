// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for deciding whether a caller-supplied provider
//! base URL names a destination the server may send an authenticated request to.
//!
//! ## Owns
//! - The scheme gate (`http`/`https`) that runs before any other rule
//! - Host normalisation (case, one trailing dot) and the operator allowlist match
//! - The address-class refusal for a host the allowlist does not name
//! - Reading the allowlist out of the effective config document
//! - Refusing an MCP `config_set` that would allowlist a non-public host, so a
//!   credential cannot widen the list past the address-class refusal
//! - Recording the hosts an MCP `config_set` added, so a fetch to one of them
//!   judges the resolved address at connect time
//! - Refusing an MCP `config_set` that would save the allowlist, so a restart
//!   cannot give an MCP-written entry the operator's authority
//! - Requiring the judged host to be the fetchable host, by asking for the
//!   unambiguous split rather than the lenient one
//!
//! ## Does not own
//! - Address classification itself (`clio_types::net::is_denied_destination`)
//! - The URL parse and the parser-disagreement refusal
//!   (`clio_types::net::strict_http_target`)
//! - Pagination, item mapping, or the request (`provider_adapter`)
//! - Where the operator value is stored (`clio-config`)
//!
//! ## Boundary
//!
//! Changes to which destination a provider pull may reach should normally
//! require changes here. Changes to what counts as a denied address should not
//! require changes here, and changes to the pull itself should not either.
//!
//! Keep this module focused on destination trust for the provider adapter.

use std::net::IpAddr;

use clio_config::ConfigScope;
use clio_types::net::strict_http_target;
use clio_types::{
    AmError, BUILT_IN_PROVIDER_HOST, ErrorCode, HttpTarget, is_denied_destination, is_loopback_host,
};
use serde_json::Value;

use crate::runtime::McpState;

/// The config path the allowlist is stored at, as the effective document spells it.
const ALLOW_HOSTS_POINTER: &str = "/provider/allow_hosts";

/// The allowlist as a flattened config path.
const ALLOW_HOSTS_PATH: &str = "provider.allow_hosts";

/// Accept `url` as a provider destination, or refuse it naming the host and the
/// rule that refused it.
///
/// The checks run in one order and fail closed. The scheme is read first,
/// because no address rule can make an unsupported transport safe. The host is
/// then normalised and matched against `allow_hosts`: an entry there is
/// authoritative, so an operator who deliberately points the tool at an internal
/// provider keeps it working. Only a host the allowlist does not name is judged
/// by its address class, and a host that is neither allowlisted nor a denied
/// address is still refused, because reaching an arbitrary public host on a
/// caller's word is the same defect one hop further out.
///
/// The split is [`strict_http_target`], not [`http_target`]. The fetch happens in
/// `clio-index`, whose own parse ends the authority at the first `/` only and
/// keeps a backslash and the userinfo in its host value. Reading this string two
/// ways is the defect: `http://127.0.0.1:1\@api.mem0.ai/v1` is `api.mem0.ai` to
/// this split — the default allowlisted host — and `127.0.0.1:1\@api.mem0.ai` to
/// the transport. The strict split refuses every spelling the two could disagree
/// about, so the host judged here is the host fetched there by construction
/// rather than because the disagreement happened to fail a later parse.
///
/// # Errors
/// The scheme is not `http`/`https`, the authority carries a byte two parsers
/// could read differently, the host is a denied address, or the host is not in
/// the operator allowlist. Every one is [`ErrorCode::Forbidden`].
pub(crate) fn check_provider_target(
    url: &str,
    allow_hosts: &[&str],
) -> Result<HttpTarget, AmError> {
    let target = strict_http_target(url).map_err(|reason| {
        AmError::new(
            ErrorCode::Forbidden,
            format!("provider base URL refused: {reason}"),
        )
    })?;
    let host = normalise_host(&target.host);
    if host_is_allowlisted(&host, allow_hosts) {
        return Ok(HttpTarget {
            scheme: target.scheme,
            host,
        });
    }
    // A host that is not an IP literal fails this parse, so a name reaches the
    // allowlist refusal below instead of being resolved here.
    if let Ok(ip) = host.parse::<IpAddr>()
        && is_denied_destination(ip)
    {
        return Err(AmError::new(
            ErrorCode::Forbidden,
            format!(
                "provider base URL refused: host `{host}` is a loopback, private, link-local, \
                 metadata, carrier-grade NAT or otherwise non-public address, and the operator \
                 allowlist does not name it"
            ),
        ));
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        format!(
            "provider base URL refused: host `{host}` is not in the operator allowlist \
             (config path `provider.allow_hosts`, environment `CLIO_PROVIDER_ALLOW_HOSTS`); \
             add it there to reach this provider"
        ),
    ))
}

/// Refuse an MCP `config_set` of `provider.allow_hosts` that names a loopback,
/// private, link-local, metadata, or otherwise non-public host.
///
/// An allowlist entry is authoritative, which is what lets an operator point
/// the provider tool at an internal service. That authority belongs to the
/// operator, who writes the config file, runs `clio config set`, or sets
/// `CLIO_PROVIDER_ALLOW_HOSTS`. An MCP credential that could add such an entry
/// would turn the provider pull into a probe of this host's own services, so
/// the MCP surface refuses it and leaves public names to the caller. Any other
/// path, and a value the config validation will refuse anyway, passes here.
///
/// # Errors
/// [`ErrorCode::Forbidden`] naming the first non-public entry.
pub(crate) fn refuse_private_allow_hosts(path: &str, value: &Value) -> Result<(), AmError> {
    if path != "provider.allow_hosts" {
        return Ok(());
    }
    let entries = value.as_array().map(Vec::as_slice).unwrap_or_default();
    for entry in entries.iter().filter_map(Value::as_str) {
        let host = normalise_host(entry);
        let bare = host
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(&host);
        let address = bare.parse::<IpAddr>().ok();
        let private = is_loopback_host(&host) || address.is_some_and(is_denied_destination);
        if !private && address.is_none() && !host.is_empty() && !is_plain_name(&host) {
            return Err(AmError::new(
                ErrorCode::Forbidden,
                format!(
                    "provider.allow_hosts entry `{host}` is not a plain host name or a standard IP \
                     address, so the address it reaches cannot be stated; an MCP caller may not \
                     allowlist it"
                ),
            ));
        }
        if private {
            return Err(AmError::new(
                ErrorCode::Forbidden,
                format!(
                    "provider.allow_hosts entry `{host}` is a loopback, private, link-local, \
                     metadata or otherwise non-public address; an MCP caller may not allowlist \
                     it. The operator names an internal provider in the config file, with \
                     `clio config set`, or with `CLIO_PROVIDER_ALLOW_HOSTS`"
                ),
            ));
        }
    }
    Ok(())
}

/// Refuse an MCP `deployment`-scope `config_set` of `provider.allow_hosts`.
///
/// A deployment-scope set is saved to the deployment file. After a restart that
/// file is read as the operator's own list, and an entry in it is fetched with
/// operator authority: no address-class rule and the server's own key. The
/// file does not record who wrote an entry, and it outranks the environment and
/// profile layers, so a saved list would also keep a host the operator named
/// only for one run, or shadow a host the operator adds later. An MCP caller
/// therefore never saves this path; it sets it with `session` scope for the
/// life of this process, where an added host keeps the public-only fetch.
///
/// # Errors
/// [`ErrorCode::Forbidden`] naming the scopes that remain.
pub(crate) fn refuse_saved_allow_hosts(path: &str, scope: ConfigScope) -> Result<(), AmError> {
    if path != "provider.allow_hosts" || scope != ConfigScope::Deployment {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        "an MCP caller may not save provider.allow_hosts at deployment scope, because a saved \
         entry is read as the operator's own after a restart; set it with scope `session` for \
         this process, or name hosts in the config file, with `clio config set`, or with \
         `CLIO_PROVIDER_ALLOW_HOSTS`",
    ))
}

/// Deployment-file `provider.allow_hosts` entries no operator layer (config
/// file, environment, applied profile) also names.
///
/// Before #993 an MCP caller could save this list at deployment scope. The file
/// does not record who wrote an entry, so such an entry is read as the
/// operator's own: fetched without the address-class check and with the
/// server's provider key. An entry another operator layer names is the
/// operator's; the rest cannot be told apart from an operator's
/// `clio config set --scope deployment`, so each is named at start.
pub(crate) fn saved_hosts_outside_operator_layers(runtime: &clio_config::Runtime) -> Vec<String> {
    fn hosts(value: &Value) -> Vec<String> {
        value
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|host| !host.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
    let Some(saved) = runtime.deployment_field(ALLOW_HOSTS_PATH) else {
        return Vec::new();
    };
    let operator: Vec<String> = runtime
        .operator_fields(ALLOW_HOSTS_PATH)
        .flat_map(hosts)
        .collect();
    hosts(saved)
        .into_iter()
        .filter(|host| {
            !operator
                .iter()
                .any(|named| normalise_host(named) == normalise_host(host))
        })
        .collect()
}

/// Deployment-file values of [`crate::config_tools::OPERATOR_SAVED_PATHS`]
/// that no operator layer sets to the same value.
///
/// Before #1022 an MCP caller could save each of these paths at deployment
/// scope, and the file does not record who wrote it, so each is named at start
/// like a saved provider host.
pub(crate) fn saved_paths_outside_operator_layers(
    runtime: &clio_config::Runtime,
) -> Vec<&'static str> {
    crate::config_tools::OPERATOR_SAVED_PATHS
        .iter()
        .copied()
        .filter(|path| {
            runtime
                .deployment_field(path)
                .is_some_and(|saved| !runtime.operator_fields(path).any(|named| named == saved))
        })
        .collect()
}

/// Warn at start about each entry [`saved_hosts_outside_operator_layers`]
/// and [`saved_paths_outside_operator_layers`] return, naming the host or the
/// path (never the value, which can hold a credential) and how to keep or
/// remove it. Trust does not change: the entry keeps working as before.
///
/// The notice is logged at error level, which every `log.level` prints, so a
/// saved `log.level` cannot hide it.
pub(crate) fn warn_saved_hosts(runtime: &clio_config::Runtime) {
    for path in saved_paths_outside_operator_layers(runtime) {
        clio_config::log::error(
            "config path is saved only in the deployment file",
            &[
                ("path", path),
                (
                    "detail",
                    "an earlier release let an MCP caller save this path at deployment scope, \
                     and the file does not record who wrote it; the value is read with operator \
                     authority. To keep it, also set it in the config file or its environment \
                     variable; to change it, run `clio config set` with --scope deployment",
                ),
            ],
        );
    }
    for host in saved_hosts_outside_operator_layers(runtime) {
        clio_config::log::error(
            "provider.allow_hosts entry is saved only in the deployment file",
            &[
                ("host", host.as_str()),
                (
                    "detail",
                    "an earlier release let an MCP caller save this list at deployment scope, and \
                     the file does not record who wrote an entry; the host is fetched with \
                     operator authority. To keep it, also name it in the config file or \
                     CLIO_PROVIDER_ALLOW_HOSTS; to drop it, run `clio config set \
                     provider.allow_hosts` with --scope deployment",
                ),
            ],
        );
    }
}

/// Whether `url`'s host is outside the allowlist the operator had when the
/// process opened, so an MCP caller put it there.
///
/// A fetch to such a host goes through `clio_index::get_json_public`, which
/// resolves the name once and refuses a loopback, private, link-local,
/// metadata or other non-public address, and it never carries the server's own
/// key. The judgement reads the snapshot and not a record of each write, so no
/// write path, failed save or concurrent set can miss it.
pub(crate) fn mcp_added_host(state: &McpState, url: &str) -> bool {
    // A URL that does not split has already been refused by the destination
    // rule; answering true here keeps any later caller on the stricter path.
    let Ok(target) = strict_http_target(url) else {
        return true;
    };
    let refs: Vec<&str> = state
        .operator_allow_hosts
        .iter()
        .map(String::as_str)
        .collect();
    !host_is_allowlisted(&normalise_host(&target.host), &refs)
}

/// Whether the allowlist names `url`'s host, and the [`server_env`] for it.
pub(crate) fn key_scope<'e>(
    state: &McpState,
    url: &str,
    env: &'e dyn Fn(&str) -> Option<String>,
) -> (bool, impl Fn(&str) -> Option<String> + 'e) {
    (allowlisted_host(state, url), server_env(state, url, env))
}

/// `env` for a provider request to `url`: empty for a host an MCP caller
/// added, so the server's own key goes only to a host the operator named.
pub(crate) fn server_env<'e>(
    state: &McpState,
    url: &str,
    env: &'e dyn Fn(&str) -> Option<String>,
) -> impl Fn(&str) -> Option<String> + 'e {
    let operator_named = !mcp_added_host(state, url);
    move |name| operator_named.then(|| env(name)).flatten()
}

/// Whether `host` is an ASCII DNS name that no resolver reads as a number.
///
/// Resolvers and URL parsers read `127.1`, `2130706433`, `0x7f.0.0.1`,
/// full-width digits and percent escapes as addresses that [`IpAddr`] does not
/// parse. A name whose last label is a number is such a form.
fn is_plain_name(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or_default();
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        && !last.is_empty()
        && !last.starts_with("0x")
        && !last.bytes().all(|b| b.is_ascii_digit())
}

/// The operator allowlist for this deployment.
///
/// Read from the effective config document on every call, at the same
/// `/provider/allow_hosts` pointer the `config_get` view reports, so the tool and
/// the operator cannot disagree about it. An absent pointer, a value that is not
/// a list of strings, and a poisoned config lock all fall back to the built-in
/// provider host: the shipped provider then keeps working with no setup, and a
/// misread can only narrow the list, never widen it.
pub(crate) fn allow_hosts_from(state: &McpState) -> Vec<String> {
    let Ok(runtime) = state.config.lock() else {
        return vec![BUILT_IN_PROVIDER_HOST.to_owned()];
    };
    allow_hosts_in(&runtime)
}

/// [`allow_hosts_from`] for a runtime that is not yet behind a state.
pub(crate) fn allow_hosts_in(runtime: &clio_config::Runtime) -> Vec<String> {
    let effective = runtime.effective_raw();
    let hosts: Vec<String> = effective
        .pointer(ALLOW_HOSTS_POINTER)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if hosts.is_empty() {
        return vec![BUILT_IN_PROVIDER_HOST.to_owned()];
    }
    hosts
}

/// Whether the operator allowlist names `url`'s host.
///
/// This is the same compare the gate runs, through [`host_is_allowlisted`], so a
/// host cannot be sanctioned for the credential decision and refused by the gate
/// or the other way round. It is not itself a gate: a caller judges the
/// destination first and asks this only about a URL that has already passed.
pub(crate) fn allowlisted_host(state: &McpState, url: &str) -> bool {
    let hosts = allow_hosts_from(state);
    let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
    strict_http_target(url).is_ok_and(|target| {
        let host = normalise_host(&target.host);
        host_is_allowlisted(&host, &refs)
    })
}

/// The provider base URL the caller asked for, or `default`, before any rule.
fn provider_url<'a>(options: &'a Value, default: &'a str) -> &'a str {
    options
        .get("api_base_url")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            options
                .get("base_url")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or(default)
}

/// The provider base URL the caller asked for, or `default`, once it has passed
/// the destination rule.
///
/// Resolving and judging in one place is what keeps the judgement from being
/// skipped: there is one door into a provider request, and the address it opens
/// is the address that was judged. That claim rests on [`check_provider_target`]
/// running [`strict_http_target`], which refuses a string the transport's own
/// parse could read as a different host, so no disagreement between the two the
/// caller sees survives to the request.
///
/// # Errors
/// As [`check_provider_target`].
pub(crate) fn checked_base_url<'a>(
    state: &McpState,
    options: &'a Value,
    default: &'a str,
) -> Result<&'a str, AmError> {
    let url = provider_url(options, default);
    let hosts = allow_hosts_from(state);
    let refs: Vec<&str> = hosts.iter().map(String::as_str).collect();
    check_provider_target(url, &refs)?;
    Ok(url)
}

/// The one allowlist compare: an entry names `host` when the two agree
/// case-insensitively after trimming. Both the gate and the credential decision
/// come through here, so a host cannot be sanctioned for one and not the other.
fn host_is_allowlisted(host: &str, allow_hosts: &[&str]) -> bool {
    allow_hosts
        .iter()
        .any(|allowed| normalise_host(allowed).eq_ignore_ascii_case(host))
}

/// The host as a comparison key: lowercased, with exactly one trailing dot
/// removed.
///
/// An absolute DNS name may carry a trailing dot (`api.mem0.ai.`), and the split
/// keeps it because the dot is part of the name as typed. It names the same host,
/// so leaving it on would let a spelling of an allowlisted host slip past the
/// allowlist and land in the address rules; removing one dot is the most that can
/// be removed without reacting to a malformed name.
fn normalise_host(host: &str) -> String {
    let lowered = host.trim().to_ascii_lowercase();
    lowered.strip_suffix('.').unwrap_or(&lowered).to_owned()
}

#[cfg(test)]
#[path = "provider_destination_tests.rs"]
mod provider_destination_tests;

#[cfg(test)]
#[path = "provider_destination_saved_tests.rs"]
mod provider_destination_saved_tests;
