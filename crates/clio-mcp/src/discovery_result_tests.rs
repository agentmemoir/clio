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
