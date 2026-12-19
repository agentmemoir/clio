// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Test-only: the provider query values are percent-encoded, so a value cannot
//! add or change a parameter.

#[test]
fn provider_query_values_are_percent_encoded() {
    let url = super::build_mem0_url(
        "https://memory.example/",
        1,
        20,
        Some("a&page=99"),
        Some("x=y #"),
    );
    assert!(url.contains("user_id=a%26page%3D99"), "{url}");
    assert!(url.contains("agent_id=x%3Dy%20%23"), "{url}");
    assert!(!url.contains("&page=99"), "{url}");
}
