// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that `inspect` fails when the key
//! store cannot be read, and never lists a row without the context it holds.
//!
//! ## Owns
//! - A key store file that stops being readable under an open server
//!
//! ## Does not own
//! - A row whose own content cannot be opened
//!   (`schema_context_read_schema_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::runtime::{McpOpenOptions, McpState};
use crate::write_tools::dispatch;
use serde_json::json;

#[test]
fn inspect_fails_when_the_key_store_cannot_be_read() {
    clio_config::secret_seal::test_key::install_process_key(
        [0x6b; clio_config::secret_key::KEY_LEN],
    );
    let dir = std::env::temp_dir().join(format!("clio-inspect-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let keys = dir.join("clio.kms.json");
    let options = McpOpenOptions {
        kms_path: Some(keys.clone()),
        ..McpOpenOptions::default()
    };
    let state = McpState::open_with_effective(&options, &json!({})).expect("state");
    let stored = dispatch(
        &state,
        "store",
        &json!({
            "item": {
                "id": "itm-keys",
                "subject_id": "subj",
                "gist": "prefers terse answers",
                "snapshot": {"entity": "terse answers", "amount": 1, "date": "2024-01-01"}
            },
            "category": "persona",
            "epistemic_kind": "fact",
            "source_text": "The user prefers terse answers (1 note since 2024-01-01).",
            "context": "why recorded",
            "bank": "bank-a",
            "actor": "agent"
        }),
    );
    assert_eq!(stored["ok"], json!(true), "{stored}");
    let readable = dispatch(&state, "inspect", &json!({"bank": "bank-a"}));
    assert_eq!(
        readable["items"][0]["context"], "why recorded",
        "{readable}"
    );

    std::fs::write(&keys, [b'x'; 8192]).expect("damage the key store");

    let out = dispatch(&state, "inspect", &json!({"bank": "bank-a"}));
    assert_eq!(out["ok"], json!(false), "{out}");
    assert_eq!(out["code"], "internal", "{out}");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
