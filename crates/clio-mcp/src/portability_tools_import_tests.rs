// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the `import` tool reads only a bundle inside the
//! export root.
//!
//! ## Owns
//! - Coverage for the `import` tool's source confinement
//!
//! ## Does not own
//! - The confinement rules themselves (`import_source_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::portability_tools_tests::{call, store_probe};
use serde_json::{Value, json};

/// An admin import of a valid bundle outside the export root is refused, and
/// the same bundle inside the root imports.
#[test]
fn import_reads_only_a_bundle_inside_the_export_root() {
    let base = std::env::temp_dir().join(format!("am-port-import-root-{}", std::process::id()));
    let root = base.join("root");
    std::fs::create_dir_all(&root).expect("root");
    let mut state = crate::runtime::McpState::open_with_effective(
        &crate::runtime::McpOpenOptions::default(),
        &json!({}),
    )
    .expect("state");
    std::sync::Arc::get_mut(&mut state)
        .expect("fresh state")
        .set_export_root(&root);
    assert_eq!(store_probe(&state, "pimp-root")["ok"], Value::Bool(true));
    let exported = call(
        &state,
        "export",
        json!({"destination": "bundle.json", "bank": "bank-a", "actor": "harness"}),
    );
    assert_eq!(exported["ok"], Value::Bool(true), "{exported}");
    let outside = base.join("outside.json");
    std::fs::copy(root.join("bundle.json"), &outside).expect("copy the bundle out");

    for source in [
        outside.to_string_lossy().into_owned(),
        "../outside.json".to_owned(),
    ] {
        let out = call(
            &state,
            "import",
            json!({"source": source, "dry_run": true, "bank": "bank-a", "actor": "harness"}),
        );
        assert_eq!(out["ok"], Value::Bool(false), "{source}: {out}");
        assert!(
            out.to_string().contains("outside the export root"),
            "{source}: {out}"
        );
    }
    let inside = call(
        &state,
        "import",
        json!({"source": "bundle.json", "dry_run": true, "bank": "bank-a", "actor": "harness"}),
    );
    assert_eq!(inside["ok"], Value::Bool(true), "{inside}");
    let _ = std::fs::remove_dir_all(&base);
}
