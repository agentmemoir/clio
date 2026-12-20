// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the parse of the `clio mcp http` `--trusted-proxy` flag.
//!
//! ## Owns
//! - The absent flag, a list of addresses in canonical form, and the refusal of
//!   an entry that is not an IP address
//!
//! ## Does not own
//! - What the lockout does with the list (`clio-mcp`'s `http_gate_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the flag's parse or its refusal changes; they never
//! change it.
//!
//! Keep this module focused on the flag's parse.

use super::trusted_proxies;
use crate::mcp_cli::tests::flags_of;
use std::net::IpAddr;
use std::process::ExitCode;

#[test]
fn an_absent_flag_names_no_address() {
    assert_eq!(
        trusted_proxies(&flags_of(&[])).expect("no flag is not an error"),
        Vec::<IpAddr>::new()
    );
}

#[test]
fn a_list_of_addresses_is_read_in_canonical_form() {
    let flags = flags_of(&[
        "--trusted-proxy",
        "192.0.2.10, ::ffff:192.0.2.11,2001:db8::1",
    ]);
    let expected: Vec<IpAddr> = ["192.0.2.10", "192.0.2.11", "2001:db8::1"]
        .iter()
        .map(|ip| ip.parse().expect("an address"))
        .collect();
    assert_eq!(trusted_proxies(&flags).expect("addresses"), expected);
}

#[test]
fn an_entry_that_is_not_an_address_is_a_usage_error() {
    for value in ["proxy.example.com", "192.0.2.10,", "192.0.2.0/24"] {
        let err =
            trusted_proxies(&flags_of(&["--trusted-proxy", value])).expect_err("not an address");
        assert_eq!(
            err.exit_code(),
            ExitCode::from(2),
            "`{value}` is a usage error"
        );
        assert!(
            err.message().contains("--trusted-proxy"),
            "{}",
            err.message()
        );
    }
}
