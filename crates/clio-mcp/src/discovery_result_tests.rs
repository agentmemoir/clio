// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the `server/discover` result.

use super::discover;
use crate::stateless::{CACHE_HINTS, SUPPORTED_REVISIONS, Transport};
use serde_json::json;

#[test]
fn discover_result_fields_follow_the_transport() {
    let stdio = discover(Transport::Stdio);
    assert_eq!(stdio["resultType"], json!("complete"), "{stdio}");
    assert_eq!(
        stdio["supportedVersions"],
        json!(SUPPORTED_REVISIONS),
        "{stdio}"
    );
    assert_eq!(
        stdio["capabilities"]["tools"]["listChanged"],
        json!(false),
        "{stdio}"
    );
    assert_eq!(stdio["ttlMs"], json!(CACHE_HINTS.ttl_ms), "{stdio}");
    assert_eq!(stdio["cacheScope"], json!(CACHE_HINTS.scope), "{stdio}");
    let http = discover(Transport::Http);
    assert_eq!(
        http["capabilities"]["tools"]["listChanged"],
        json!(true),
        "{http}"
    );
}

#[test]
fn discover_instructions_name_clio_and_retrieve() {
    for transport in [Transport::Stdio, Transport::Http] {
        let result = discover(transport);
        let instructions = result["instructions"].clone();
        let text = instructions.as_str().unwrap_or_default();
        for word in ["Clio", "retrieve", "store"] {
            assert!(text.contains(word), "{word} is missing from {instructions}");
        }
        for phrase in [
            "call retrieve first",
            "admission gate",
            "a rejected write returns its reason",
        ] {
            assert!(
                text.contains(phrase),
                "{phrase} is missing from {instructions}"
            );
        }
    }
}
