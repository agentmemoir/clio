// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Schema tests for the `source_text` byte bound: every published property of
//! that name states the maximum the verifying write path enforces.

use crate::schema::schema_pack;
use crate::store_write::SOURCE_TEXT_MAX_BYTES;
use serde_json::{Value, json};

/// Walks a JSON value and checks every `properties.source_text` it holds.
fn walk(value: &Value, found: &mut usize) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties")
                && let Some(prop) = props.get("source_text")
            {
                assert_eq!(prop["maxLength"], json!(SOURCE_TEXT_MAX_BYTES), "{prop}");
                let desc = prop["description"].as_str().unwrap_or_default();
                assert!(desc.contains("65536 UTF-8 bytes"), "{desc}");
                *found += 1;
            }
            for child in map.values() {
                walk(child, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                walk(item, found);
            }
        }
        _ => {}
    }
}

#[test]
fn every_source_text_property_publishes_the_utf8_byte_bound() {
    let mut found = 0;
    walk(&schema_pack(), &mut found);
    assert!(found >= 3, "only {found} source_text properties found");
}
