// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! Tests the create report: the JSON facts a script parses and the human view
//! an operator reads, including when the key-material warning must appear.
//!
//! ## Owns
//! - The `keys` object and its warning, in the JSON payload
//! - The counted rows: the headline numbers and the per-table map
//! - The human view's key, schema, and warning lines
//!
//! ## Does not own
//! - The archive assembly and the snapshot itself (see `backup_create_cli`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{KEY_MATERIAL_WARNING, payload, render};
use crate::backup_create_cli::SnapshotView;
use clio_backup::CreateReport;
use serde_json::Value;
use std::path::PathBuf;

fn report(keys: bool) -> CreateReport {
    CreateReport {
        id: "snap-1".into(),
        path: PathBuf::from("/backups/snap-1.tar.gz"),
        archive_bytes: 500,
        payload_bytes: 800,
        uncompressed_bytes: 1000,
        compression_ratio: 2.0,
        duration_ms: 12,
        keys_included: keys,
        keys_subjects: if keys { 3 } else { 0 },
    }
}

fn facts(schema: Option<&str>, version: Option<&str>) -> SnapshotView {
    SnapshotView {
        backend: "sqlite".into(),
        schema: schema.map(str::to_owned),
        database: "clio.db".into(),
        duration_ms: 7,
        started_at: "2026-12-21T07:00:00Z".into(),
        table_counts: vec![
            ("audit".into(), 9),
            ("items".into(), 4),
            ("triples".into(), 2),
        ],
        schema_version: version.map(str::to_owned),
    }
}

#[test]
fn the_key_warning_appears_only_when_a_key_member_is_carried() {
    let with = payload(&report(true), &facts(None, Some("7")));
    assert_eq!(with["keys"]["included"], Value::Bool(true));
    assert_eq!(with["keys"]["subjects"], 3);
    assert_eq!(with["keys"]["warning"], KEY_MATERIAL_WARNING);

    let without = payload(&report(false), &facts(None, Some("7")));
    assert_eq!(without["keys"]["included"], Value::Bool(false));
    assert!(without["keys"].get("warning").is_none());
}

#[test]
fn the_payload_carries_the_identity_and_the_counts() {
    let p = payload(&report(false), &facts(None, None));
    assert_eq!(p["ok"], Value::Bool(true));
    assert_eq!(p["snapshot_id"], "snap-1");
    assert_eq!(p["path"], "/backups/snap-1.tar.gz");
    assert_eq!(p["schema_version"], Value::Null);
    assert_eq!(p["counts"]["complete"], Value::Bool(true));
    assert_eq!(p["counts"]["tables"], 3);
    assert_eq!(p["counts"]["items"], 4);
    assert_eq!(p["counts"]["triples"], 2);
    assert_eq!(p["counts"]["by_table"]["audit"], 9);
}

#[test]
fn a_missing_headline_table_reads_as_zero() {
    let mut view = facts(None, None);
    view.table_counts = vec![("audit".into(), 9)];
    let p = payload(&report(false), &view);
    assert_eq!(p["counts"]["items"], 0);
    assert_eq!(p["counts"]["triples"], 0);
}

#[test]
fn the_human_view_names_the_keys_and_warns_only_when_they_are_carried() {
    let with = render(&report(true), &facts(None, Some("7")));
    assert!(with.starts_with("snapshot snap-1 -> /backups/snap-1.tar.gz"));
    assert!(with.contains("keys included (3 subjects)"));
    assert!(with.contains(&format!("  warning: {KEY_MATERIAL_WARNING}")));

    let without = render(&report(false), &facts(None, None));
    assert!(without.contains("keys not included"));
    assert!(without.contains("schema unknown"));
    assert!(!without.contains("warning:"));
}

#[test]
fn the_human_view_names_the_store_schema_only_when_there_is_one() {
    let postgres = render(&report(false), &facts(Some("clio_v2"), Some("7")));
    assert!(postgres.contains(" · store schema clio_v2"));

    let sqlite = render(&report(false), &facts(None, Some("7")));
    assert!(!sqlite.contains("store schema"));
    assert!(sqlite.contains("counts 3 tables (items 4, triples 2)"));
}
