// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Schema pack tests: (pack validates), (enum split)
//! (category `schema` value vs `tool_schema` vocabulary), write-set presence.

use super::*;
use crate::{bound_tools, bound_write_tools};
use serde_json::Value;

fn pack() -> Value {
    schema_pack()
}

#[test]
fn t0_export_json_matches_the_pack_with_one_element_per_line() {
    let pack = pack();
    let raw = to_export_json(&pack);
    let parsed: Value = serde_json::from_str(&raw).expect("export JSON parses");
    assert_eq!(parsed, pack);
    for tool in pack["tools"].as_array().expect("tools array") {
        let encoded = format!("    {}", serde_json::to_string(tool).expect("tool"));
        assert!(
            raw.lines()
                .any(|line| line.trim_end_matches(',') == encoded),
            "one tool per line: {encoded}"
        );
    }
}

#[test]
fn t01_pack_contains_all_core_catalog_tools_with_valid_schemas() {
    let pack = pack();
    assert_eq!(pack["format"], PACK_FORMAT);
    assert_eq!(pack["mcp_protocol_revision"], MCP_PROTOCOL_REVISION);
    let tools = pack["tools"].as_array().expect("tools array");
    for tool in tools {
        let defects = validate_tool_schema(tool);
        assert!(defects.is_empty(), "{defects:?}");
    }
    // The pack publishes exactly the bound tool set (Core + additive +
    // portability + config/ranking). Assert the exact published name
    // set, so both a missing and an extra tool fail the test — not merely
    // presence.
    let mut published: Vec<&str> = catalog_defs().iter().map(|d| d.name).collect();
    published.sort_unstable();
    let mut expected: Vec<&str> = bound_tools();
    expected.sort_unstable();
    assert_eq!(published, expected);
}

#[test]
fn t02_epistemic_kind_and_update_rule_are_separate_enums() {
    let pack = pack();
    let find = |name: &str| {
        pack["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|t| t["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("{name} missing"))
            .clone()
    };
    let update = find("update");
    let rule = &update["inputSchema"]["properties"]["update_rule"]["enum"];
    assert_eq!(rule, &serde_json::json!(["discrete", "continuous"]));
    let store = find("store");
    let kind = &store["inputSchema"]["properties"]["epistemic_kind"]["enum"];
    assert_eq!(kind, &serde_json::json!(["fact", "belief"]));
    // Enum values stay separate: update never accepts fact/belief as a rule.
    assert!(
        !rule
            .as_array()
            .expect("enum")
            .contains(&Value::from("fact"))
    );
    assert!(
        !rule
            .as_array()
            .expect("enum")
            .contains(&Value::from("belief"))
    );
}

#[test]
fn t14_category_schema_appears_only_as_enum_value() {
    let pack = pack();
    let raw = serde_json::to_string(&pack).expect("serialize");
    assert!(
        !raw.contains("\"title\""),
        "pack must not carry a title that could collide with category `schema`"
    );
    let store = pack["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|t| t["name"].as_str() == Some("store"))
        .expect("store")
        .clone();
    let categories = store["inputSchema"]["properties"]["category"]["enum"]
        .as_array()
        .expect("category enum");
    assert!(categories.iter().any(|v| v.as_str() == Some("schema")));
}

#[test]
fn every_bound_write_tool_is_in_the_pack() {
    let pack = pack();
    let names: Vec<&str> = pack["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for bound in bound_write_tools() {
        assert!(
            names.contains(bound),
            "bound tool `{bound}` missing from pack"
        );
    }
}

#[test]
fn catalog_hash_is_deterministic_and_covers_tools() {
    let a = pack();
    let b = pack();
    assert_eq!(a["catalog_hash"], b["catalog_hash"]);
    let empty = catalog_hash(&[]);
    assert_ne!(a["catalog_hash"], Value::from(empty));
}

/// The sorted tool names a pack publishes.
fn published_names(pack: &Value) -> Vec<String> {
    let mut names: Vec<String> = pack["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    names.sort_unstable();
    names
}

/// A narrowed pack publishes exactly the tools its preset's groups hold, and a
/// group the preset does not reach is absent rather than published.
#[test]
fn a_group_selection_narrows_the_pack_to_its_presets_tools() {
    let preset = clio_types::ToolPreset::Minimal;
    let narrowed = schema_pack_for_selection(&preset.resolve(), preset.tool_names());
    let mut expected: Vec<String> = preset
        .tools()
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    expected.sort_unstable();
    assert_eq!(published_names(&narrowed), expected);
    assert_eq!(narrowed["format"], PACK_FORMAT);
    assert_eq!(narrowed["mcp_protocol_revision"], MCP_PROTOCOL_REVISION);
    assert!(
        published_names(&narrowed).contains(&"store".to_owned()),
        "the minimal preset publishes store: {:?}",
        published_names(&narrowed)
    );
}

/// The `all` preset reaches every group, so its pack publishes the same tool
/// names as the full pack.
#[test]
fn the_all_preset_publishes_the_full_packs_tools() {
    let preset = clio_types::ToolPreset::All;
    let narrowed = schema_pack_for_selection(&preset.resolve(), preset.tool_names());
    assert_eq!(published_names(&narrowed), published_names(&pack()));
}

/// The narrowed pack carries the same document shape as the full one, and its
/// hash covers the tools it publishes rather than the whole catalog.
#[test]
fn a_narrowed_pack_keeps_the_pack_shape_and_hashes_only_its_tools() {
    let preset = clio_types::ToolPreset::Minimal;
    let narrowed = schema_pack_for_selection(&preset.resolve(), preset.tool_names());
    let full = pack();
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("a pack object")
            .keys()
            .cloned()
            .collect();
        keys.sort_unstable();
        keys
    };
    assert_eq!(keys(&narrowed), keys(&full));
    assert_eq!(
        narrowed["catalog_hash_definition"],
        full["catalog_hash_definition"]
    );
    assert_ne!(narrowed["catalog_hash"], full["catalog_hash"]);
    let tools: Vec<Value> = narrowed["tools"].as_array().expect("tools array").clone();
    assert_eq!(narrowed["catalog_hash"], Value::from(catalog_hash(&tools)));
}

#[test]
fn validate_flags_broken_schemas() {
    let mut tool = serde_json::json!({
        "name": "x",
        "inputSchema": {
            "type": "string",
            "properties": {},
            "required": ["missing"]
        }
    });
    let defects = validate_tool_schema(&tool);
    assert_eq!(defects.len(), 2);
    tool.as_object_mut().expect("object").remove("inputSchema");
    assert_eq!(validate_tool_schema(&tool).len(), 1);
}

#[test]
fn pack_revision_is_pinned() {
    assert_eq!(pack()["mcp_protocol_revision"], MCP_PROTOCOL_REVISION);
    assert_eq!(MCP_PROTOCOL_REVISION, "2026-07-28");
}

#[test]
fn pack_publishes_no_roadmap_phase_number() {
    let text = pack().to_string();
    assert!(!text.contains("honored_from_phase"), "{text}");
    assert!(
        !text.to_ascii_lowercase().contains("phase 0"),
        "the published pack must not name a roadmap phase: {text}"
    );
}

/// A dangling `$ref` inside inputSchema is reported as a structural defect, so
/// an unresolvable JSON Pointer can never ship in the pack.
#[test]
fn validate_flags_unresolvable_ref_pointers() {
    let mut tool = serde_json::json!({
        "name": "x",
        "inputSchema": {
            "type": "object",
            "properties": {"a": {"$ref": "#/definitions/missing"}},
            "required": []
        }
    });
    let defects = validate_tool_schema(&tool);
    assert_eq!(defects.len(), 1, "{defects:?}");
    assert!(defects[0].contains("unresolvable $ref"), "{defects:?}");
    tool["inputSchema"]["definitions"] = serde_json::json!({"missing": {"type": "string"}});
    let after_definition = validate_tool_schema(&tool);
    assert!(after_definition.is_empty(), "{after_definition:?}");
    // A bare `#` self-reference resolves to the document root.
    tool["inputSchema"]["properties"]["a"] = serde_json::json!({"$ref": "#"});
    let after_self_ref = validate_tool_schema(&tool);
    assert!(after_self_ref.is_empty(), "{after_self_ref:?}");
}

/// One tool definition from the published schema pack.
fn tool_def(name: &str) -> Value {
    pack()["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|t| t["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("{name} missing"))
        .clone()
}

#[test]
fn no_published_tool_accepts_a_duplicate_waiver() {
    // The exact-duplicate rejection is unconditional. No published tool may
    // offer a caller argument that turns it off, because a schema that declares
    // one advertises a waiver the gate no longer honors.
    let tools = pack()["tools"].as_array().expect("tools").clone();
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or("?");
        assert!(
            tool["inputSchema"]["properties"]
                .get("allow_duplicate")
                .is_none(),
            "{name} still publishes the duplicate waiver: {}",
            tool["inputSchema"]
        );
    }
}

#[test]
fn context_property_says_it_is_not_searchable() {
    // An agent that tags an item `context: "goals"` and later recalls "my
    // goals" gets nothing, because context is never a retrieval signal. Every
    // tool carrying the property shares one description, so pinning it here
    // covers all of them.
    for tool in [
        "store",
        "admit_preview",
        "triple_add",
        "task_upsert",
        "failure_record",
        "persona_put_stable",
        "canonical_put",
    ] {
        let context = tool_def(tool)["inputSchema"]["properties"]["context"].clone();
        let desc = context["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool} has no context description"));
        assert!(
            desc.contains("not searchable"),
            "{tool} must tell the model context is not searchable: {desc}"
        );
    }
}

/// The production gate counts UTF-8 bytes, so the published bound names that
/// unit; a caller who reads "bytes" as characters would overshoot the limit.
#[test]
fn context_property_publishes_the_utf8_byte_bound() {
    for tool in [
        "store",
        "admit_preview",
        "triple_add",
        "task_upsert",
        "failure_record",
        "persona_put_stable",
        "canonical_put",
    ] {
        let context = tool_def(tool)["inputSchema"]["properties"]["context"].clone();
        let desc = context["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool} has no context description"));
        assert!(
            desc.contains("4096 UTF-8 bytes"),
            "{tool} must publish the UTF-8 byte bound: {desc}"
        );
    }
}

#[test]
fn store_does_not_borrow_consolidates_force() {
    // `consolidate` owns `force` for its full maintenance wave. `store` must not
    // reuse the name, or one flag means two things across the catalog and a
    // client can pass the wrong intent silently.
    assert!(
        tool_def("consolidate")["inputSchema"]["properties"]
            .get("force")
            .is_some(),
        "consolidate keeps its own force"
    );
    assert!(
        tool_def("store")["inputSchema"]["properties"]
            .get("force")
            .is_none(),
        "store must not borrow consolidate's force name"
    );
}

#[test]
fn consolidate_publishes_bank_as_its_selector_and_no_scope() {
    // The selector was renamed with no alias, so the published schema must not
    // offer `scope`: a conforming client rejects the old name instead of the
    // selector silently falling back to the context bank. `force` describes the
    // full wave it now performs, not only the dirty-path refresh.
    let properties = tool_def("consolidate")["inputSchema"]["properties"].clone();
    assert!(properties.get("scope").is_none(), "{properties}");
    let bank = properties["bank"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(bank.contains("Target bank"), "{bank}");
    let force = properties["force"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(force.contains("refresh"), "{force}");
    assert!(force.contains("reconcile"), "{force}");
}

#[test]
fn the_stats_row_names_its_lists_band_unit_and_tier_split() {
    // A caller reading only the published row must learn what the two lists
    // are, what unit the age bands use, that the band boundaries are visible
    // in the report, which pressure counts can appear, and that `tier` on this
    // surface means only the semantic-versus-episodic split.
    let row = tool_def("stats");
    let description = row["description"].as_str().expect("stats description");
    assert!(description.contains("`by_age_band`"), "{description}");
    assert!(
        description.contains("`by_provenance_class`"),
        "{description}"
    );
    assert!(description.contains("half-life"), "{description}");
    assert!(
        description.contains("boundaries in days appear in its label"),
        "{description}"
    );
    for count in ["flagged", "stale summaries", "archive candidates"] {
        assert!(description.contains(count), "{description}");
    }
    assert!(
        description.contains("semantic-versus-episodic"),
        "{description}"
    );
    assert!(description.contains("nothing else"), "{description}");
}

/// The published FNV-1a 64-bit vectors for the empty string, "a", and
/// "foobar", so the hash convention cannot drift without failing here.
#[test]
fn fnv1a64_hex_matches_the_published_reference_vectors() {
    assert_eq!(fnv1a64_hex(b""), "fnv1a64:cbf29ce484222325");
    assert_eq!(fnv1a64_hex(b"a"), "fnv1a64:af63dc4c8601ec8c");
    assert_eq!(fnv1a64_hex(b"foobar"), "fnv1a64:85944171f73967e8");
}

#[test]
fn fnv1a64_hex_changes_when_the_input_changes() {
    assert_ne!(fnv1a64_hex(b"flag-a"), fnv1a64_hex(b"flag-b"));
}

/// The pack hash is FNV-1a over the concatenation of each tool's compact
/// encoding in registry order, produced by the one shared implementation. The
/// hash covers the tools the pack emits, in the shape the pack ships.
#[test]
fn catalog_hash_is_fnv1a64_over_concatenated_compact_tool_bytes() {
    let tools: Vec<Value> = catalog_defs().iter().map(ToolDef::to_tool).collect();
    let mut canonical = Vec::new();
    for tool in &tools {
        let encoded = serde_json::to_string(tool).expect("serialize");
        canonical.extend_from_slice(encoded.as_bytes());
    }
    assert_eq!(catalog_hash(&tools), fnv1a64_hex(&canonical));
    let emitted: Vec<Value> = pack()["tools"].as_array().expect("tools array").clone();
    assert_eq!(pack()["catalog_hash"], Value::from(catalog_hash(&emitted)));
}

#[test]
fn every_source_text_property_publishes_the_utf8_byte_bound() {
    fn walk(value: &Value, found: &mut usize) {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(props)) = map.get("properties")
                    && let Some(prop) = props.get("source_text")
                {
                    assert_eq!(
                        prop["maxLength"],
                        serde_json::json!(crate::store_write::SOURCE_TEXT_MAX_BYTES),
                        "{prop}"
                    );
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
    let mut found = 0;
    walk(&pack(), &mut found);
    assert!(found >= 3, "only {found} source_text properties found");
}
