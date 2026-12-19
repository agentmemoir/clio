// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the destination-trust rule a provider
//! base URL has to pass before the adapter builds a request for it.
//!
//! ## Owns
//! - One rejection per address class, plus the allowlist and scheme decisions
//! - The rejections that only one rule can produce, so the test fails when that
//!   rule is removed rather than passing on a broader rule
//! - The refused spellings where the gate's split and the transport's split
//!   disagree about the host
//! - The trailing-dot and case normalisation the allowlist compare depends on
//!
//! ## Does not own
//! - Address classification itself (`clio-types/src/net_tests.rs`)
//! - The adapter's use of the rule (`provider_adapter_destination_tests.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use clio_types::ErrorCode;

use super::{check_provider_target, normalise_host, refuse_private_allow_hosts};

/// The refusals every non-allowlisted destination receives, so a test states the
/// rule it expects rather than one wording.
fn refused(url: &str) -> clio_types::AmError {
    check_provider_target(url, &[]).expect_err("must be refused")
}

#[test]
fn an_ipv4_loopback_destination_is_refused() {
    let err = refused("http://127.0.0.1:8080/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("127.0.0.1"), "{err}");
}

#[test]
fn an_ipv4_private_destination_is_refused() {
    let err = refused("https://10.0.0.1/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("10.0.0.1"), "{err}");
}

#[test]
fn a_metadata_link_local_destination_is_refused() {
    let err = refused("http://169.254.169.254/latest/meta-data/");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("169.254.169.254"), "{err}");
}

#[test]
fn an_ipv4_carrier_grade_nat_destination_is_refused() {
    let err = refused("http://100.64.0.1/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("100.64.0.1"), "{err}");
}

#[test]
fn an_ipv6_loopback_destination_is_refused() {
    let err = refused("http://[::1]:8080/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("::1"), "{err}");
}

#[test]
fn an_ipv6_unique_local_destination_is_refused() {
    let err = refused("http://[fd00::1]/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("fd00::1"), "{err}");
}

#[test]
fn an_ipv6_link_local_destination_is_refused() {
    let err = refused("http://[fe80::1]/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("fe80::1"), "{err}");
}

#[test]
fn an_ipv4_mapped_loopback_destination_is_refused() {
    // This is not an IPv6 loopback literal, so only the canonical form exposes
    // the embedded IPv4 loopback that makes it a denial.
    let err = refused("http://[::ffff:127.0.0.1]/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
}

#[test]
fn an_ipv4_mapped_metadata_destination_is_refused() {
    let err = refused("http://[::ffff:169.254.169.254]/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
}

#[test]
fn a_nat64_metadata_destination_is_refused() {
    // 64:ff9b::a9fe:a9fe carries 169.254.169.254; the prefix is globally
    // reachable on paper, so only the decode catches it. The message is what
    // makes this a test of the address rule rather than of the allowlist: an
    // undecoded address reaches the "not in the operator allowlist" refusal
    // instead of the "non-public address" one.
    let err = refused("http://[64:ff9b::a9fe:a9fe]/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("non-public address"), "{err}");
}

#[test]
fn a_local_use_nat64_metadata_destination_is_refused() {
    // The `/48` prefix reserved for local use carries the same address and is
    // marked not globally reachable, so it must be decoded too.
    for url in [
        "http://[64:ff9b:1::a9fe:a9fe]/v1",
        "http://[64:ff9b:1::7f00:1]/v1",
        "http://[64:ff9b:1:2:3:4:a9fe:a9fe]/v1",
    ] {
        let err = refused(url);
        assert_eq!(err.code, ErrorCode::Forbidden, "{url}");
        assert!(err.message.contains("non-public address"), "{url}: {err}");
    }
}

#[test]
fn an_allowlisted_host_is_accepted_even_when_its_address_is_private() {
    // An operator deliberately pointing at an internal provider must keep
    // working, so the allowlist outranks the address class.
    for url in [
        "http://127.0.0.1:8080/v1",
        "http://10.0.0.5/v1",
        "http://[fd00::1]/v1",
    ] {
        let target = check_provider_target(url, &["127.0.0.1", "10.0.0.5", "fd00::1"])
            .expect("an allowlisted host is accepted");
        let host = target.host;
        assert!(
            ["127.0.0.1", "10.0.0.5", "fd00::1"].contains(&host.as_str()),
            "{host}"
        );
    }
}

#[test]
fn the_allowlist_compare_ignores_case() {
    let target = check_provider_target("https://API.Example.COM/v1", &["api.example.com"])
        .expect("case is not part of the host");
    assert_eq!(target.host, "api.example.com");
}

#[test]
fn a_trailing_dot_does_not_escape_the_allowlist() {
    // `parse_scheme_host` keeps the trailing dot because it is part of the name
    // as typed, so a plain compare would refuse an allowlisted host spelled the
    // absolute way.
    let target = check_provider_target("https://api.mem0.ai./v1", &["api.mem0.ai"])
        .expect("one trailing dot names the same host");
    assert_eq!(target.host, "api.mem0.ai");
}

#[test]
fn a_bare_localhost_name_is_refused_by_address_class() {
    // `localhost` is a name, not an IP literal, so it reaches the allowlist
    // refusal; either way it never reaches a request without an operator entry.
    let err = refused("http://localhost.:8080/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("localhost"), "{err}");
}

#[test]
fn a_non_http_scheme_is_refused_before_any_address_rule() {
    // Each URL's host IS allowlisted, so the scheme rule is the only rule left
    // that can refuse it. With an empty allowlist every URL is refused by the
    // allowlist instead and this test would pass with the scheme check deleted.
    for (url, host) in [
        ("ftp://api.mem0.ai/v1", "api.mem0.ai"),
        ("postgres://db.example.com/clio", "db.example.com"),
        ("file://api.mem0.ai/v1", "api.mem0.ai"),
    ] {
        let err = check_provider_target(url, &[host])
            .expect_err("the allowlist names the host, so only the scheme can refuse this");
        assert_eq!(err.code, ErrorCode::Forbidden, "{url}");
        assert!(
            err.message.contains("must be http:// or https://"),
            "the refusal must name the scheme rule: {url}: {err}"
        );
    }
}

#[test]
fn a_transport_split_the_gate_does_not_share_is_refused() {
    // The transport ends the authority at the first `/` only and keeps the
    // userinfo and the backslash in its host, so it would connect to
    // `127.0.0.1:34311\@api.mem0.ai`. The lenient split reads the same string as
    // `api.mem0.ai` — the default allowlisted host — so an allowlist that names
    // it must not be enough to admit this.
    for url in [
        "http://127.0.0.1:34311\\@api.mem0.ai/v1",
        "http://127.0.0.1:34311\\@api.mem0.ai",
        "http://127.0.0.1\\@api.mem0.ai/v1",
        "http://api.mem0.ai\\@127.0.0.1/v1",
        "http://user:pw@127.0.0.1:34311/v1",
        "http://api.mem0.ai@127.0.0.1:34311/v1",
    ] {
        let err = check_provider_target(url, &["api.mem0.ai", "127.0.0.1"])
            .expect_err("the two parsers read this authority differently");
        assert_eq!(err.code, ErrorCode::Forbidden, "{url}");
        assert!(
            err.message.contains("cannot be stated"),
            "the refusal must name the ambiguous authority: {url}: {err}"
        );
    }
}

#[test]
fn an_unlisted_public_host_is_refused() {
    let err = refused("https://attacker.example.com/v1");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(err.message.contains("attacker.example.com"), "{err}");
    assert!(err.message.contains("allowlist"), "{err}");
}

#[test]
fn normalisation_removes_one_trailing_dot_and_lowercases() {
    assert_eq!(normalise_host("API.Mem0.AI."), "api.mem0.ai");
    assert_eq!(normalise_host("api.mem0.ai"), "api.mem0.ai");
    // Only one dot goes, so a malformed name keeps the shape it was typed in.
    assert_eq!(normalise_host("api.mem0.ai.."), "api.mem0.ai.");
}

/// An MCP caller may allowlist a public name but not a host that would turn the
/// provider pull into a probe of this machine or its network.
#[test]
fn an_mcp_allowlist_entry_may_not_name_a_non_public_host() {
    for host in [
        "127.0.0.1",
        "localhost",
        "box.localhost",
        "LOCALHOST.",
        "[::1]",
        "::1",
        "10.0.0.5",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "[::ffff:127.0.0.1]",
    ] {
        let value = serde_json::json!(["api.mem0.ai", host]);
        let err = refuse_private_allow_hosts("provider.allow_hosts", &value)
            .expect_err("a non-public entry is refused");
        assert_eq!(err.code, ErrorCode::Forbidden, "{host}: {err:?}");
        assert!(err.message.contains("operator"), "{host}: {err:?}");
    }
    refuse_private_allow_hosts(
        "provider.allow_hosts",
        &serde_json::json!(["api.example.com"]),
    )
    .expect("a public name passes");
    refuse_private_allow_hosts("embed.url", &serde_json::json!("http://127.0.0.1:1"))
        .expect("another path is not this rule's");
}

/// A state whose effective config carries `provider`.
fn state_with(provider: &serde_json::Value) -> std::sync::Arc<crate::runtime::McpState> {
    crate::runtime::McpState::open_with_effective(
        &crate::runtime::McpOpenOptions::default(),
        &serde_json::json!({ "provider": provider }),
    )
    .expect("state")
}

/// The allowlist falls back to the built-in host when none is set, and the
/// base URL and the allowlist compare read the operator list from the state.
#[test]
fn the_state_allowlist_drives_the_base_url_and_the_host_compare() {
    let unset = state_with(&serde_json::json!({}));
    assert_eq!(
        super::allow_hosts_from(&unset),
        vec![clio_types::BUILT_IN_PROVIDER_HOST.to_owned()]
    );
    let set = state_with(
        &serde_json::json!({ "allow_hosts": [" Internal.Example.com ", "", "api.example.com", "b.example.com"] }),
    );
    assert_eq!(
        super::allow_hosts_from(&set),
        ["Internal.Example.com", "api.example.com", "b.example.com"]
    );
    assert!(super::allowlisted_host(
        &set,
        "https://internal.example.com/v1"
    ));
    assert!(!super::allowlisted_host(
        &set,
        "https://other.example.com/v1"
    ));
    let default = "https://api.example.com";
    let pick = |options: serde_json::Value| {
        super::checked_base_url(&set, &options, default).map(str::to_owned)
    };
    assert_eq!(pick(serde_json::json!({})).as_deref(), Ok(default));
    assert_eq!(
        pick(serde_json::json!({ "api_base_url": "", "base_url": "https://b.example.com" }))
            .as_deref(),
        Ok("https://b.example.com")
    );
    let err = pick(serde_json::json!({ "api_base_url": "http://127.0.0.1:1" }))
        .expect_err("a loopback base URL is refused");
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
}

/// Regression for #975: a host an MCP `config_set` added to the allowlist was
/// fetched with the plain resolver, so a public-looking name that resolves to a
/// private address skipped the address-class rule. The host is now recorded,
/// and the adapter fetches it through `clio_index::get_json_public`.
#[test]
fn a_host_added_over_mcp_is_fetched_public_only_and_an_operator_host_is_not() {
    let state = state_with(&serde_json::json!({ "allow_hosts": ["internal.example.com"] }));
    let set = serde_json::json!({
        "path": "provider.allow_hosts",
        "value": ["internal.example.com", "Added.Example.com."],
        "scope": "session",
    });
    crate::config_tools::dispatch_write(&state, "config_set", &set).expect("the set applies");
    assert!(super::mcp_added_host(
        &state,
        "https://added.example.com/v1"
    ));
    assert!(
        !super::mcp_added_host(&state, "https://internal.example.com/v1"),
        "an entry the operator already named keeps its authority"
    );
    // An entry spelled with a trailing dot is allowlisted as well as judged.
    assert!(super::allowlisted_host(
        &state,
        "https://added.example.com/v1"
    ));
    // Removing an operator host and adding it again keeps its authority.
    for value in [["api.mem0.ai"], ["internal.example.com"]] {
        let set = serde_json::json!({
            "path": "provider.allow_hosts", "value": value, "scope": "session",
        });
        crate::config_tools::dispatch_write(&state, "config_set", &set).expect("the set applies");
    }
    assert!(!super::mcp_added_host(
        &state,
        "https://internal.example.com/v1"
    ));
}

/// Writes the allowlist past the tool, as a save that failed or a set that is
/// still in flight leaves it: nothing but the runtime names the host.
fn write_allowlist(state: &crate::runtime::McpState, hosts: &[&str]) {
    let _ = state.config.lock().expect("config").config_set(
        "provider.allow_hosts",
        serde_json::json!(hosts),
        clio_config::ConfigScope::Session,
    );
    assert_eq!(super::allow_hosts_from(state), hosts);
}

#[test]
fn a_host_the_operator_did_not_name_gets_no_server_key_and_no_private_fetch() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let base = format!(
        "http://127.0.0.1:{}",
        listener.local_addr().expect("addr").port()
    );
    let state = state_with(&serde_json::json!({}));
    write_allowlist(&state, &["127.0.0.1"]);

    let env = |_: &str| Some("server-secret".to_owned());
    assert_eq!(super::server_env(&state, &base, &env)("KEY"), None);
    assert!(
        super::server_env(&state, "https://api.mem0.ai/v1", &env)("KEY").is_some(),
        "the operator's host keeps the server key"
    );

    let args = serde_json::json!({
        "provider": "mem0",
        "credentials": { "api_key": "caller-key" },
        "options": { "api_base_url": base, "user_id": "u" },
    });
    let err = crate::provider_adapter::import_mem0(&state, &args, &env)
        .expect_err("a loopback host added at run time is refused");
    assert!(
        err.message.contains("non-public address"),
        "{}",
        err.message
    );
    assert!(listener.accept().is_err(), "nothing connects");
}

/// A resolver reads these as loopback or metadata addresses, though the
/// standard address parser does not.
#[test]
fn a_numeric_host_spelling_is_not_allowlisted_by_a_caller() {
    for host in [
        "127.1",
        "2130706433",
        "2852039166",
        "0x7f.0.0.1",
        "0x7f000001",
        "0177.0.0.1",
        "127.0.0.1..",
        "１２７.0.0.1",
        "%31%32%37.0.0.1",
    ] {
        let value = serde_json::json!([host]);
        assert!(
            super::refuse_private_allow_hosts("provider.allow_hosts", &value).is_err(),
            "must refuse {host}"
        );
    }
    let value = serde_json::json!(["api.mem0.ai.", "8.8.8.8", "a-1.example_x.com"]);
    assert!(super::refuse_private_allow_hosts("provider.allow_hosts", &value).is_ok());
}
