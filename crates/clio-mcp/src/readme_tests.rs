// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Test-only: every README line that names a removed credential flag or
//! variable says it was removed, so no line describes one as accepted.

const README: &str = include_str!("../README.md");

#[test]
fn the_readme_names_no_removed_credential_source_as_accepted() {
    for line in README
        .lines()
        .filter(|line| line.contains("--auth-token") || line.contains("CLIO_MCP_TOKEN"))
    {
        assert!(
            line.contains("removed")
                || line.contains("not accepted")
                || line.contains("usage error"),
            "a line names a removed credential source without saying so: {line}"
        );
    }
}
