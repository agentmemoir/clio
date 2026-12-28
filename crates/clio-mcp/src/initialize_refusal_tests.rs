// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! The `initialize` refusal over the HTTP POST route.

use crate::http_candidate_fixtures::{body, check_error_envelope, post, spawn_candidate};
use serde_json::json;

#[test]
fn http_initialize_refusal_names_the_supported_versions() {
    let port = spawn_candidate();
    let meta = json!({ "io.modelcontextprotocol/protocolVersion": "2025-06-18" });
    let cases = [
        (
            json!({ "protocolVersion": "2025-11-25" }),
            Some("2025-11-25"),
        ),
        (json!({ "_meta": meta }), Some("2025-06-18")),
        (json!({}), None),
    ];
    let with_headers = "MCP-Protocol-Version: 2025-11-25\r\nMcp-Method: initialize\r\n";
    for (params, requested) in cases {
        let frame = json!({ "jsonrpc": "2.0", "id": 7, "method": "initialize", "params": params });
        let mut data = json!({ "supported": [crate::MCP_PROTOCOL_REVISION] });
        if let Some(requested) = requested {
            data["requested"] = json!(requested);
        }
        for headers in ["", with_headers] {
            let response = post(port, &frame, headers);
            let answer = body(&response);
            assert_eq!(response.status, 400, "{headers:?}: {answer}");
            check_error_envelope(&answer, 7).expect("an error envelope");
            assert_eq!(
                answer["error"]["code"],
                json!(-32022),
                "{headers:?}: {answer}"
            );
            assert_eq!(answer["error"]["data"], data, "{headers:?}: {answer}");
        }
    }
}
