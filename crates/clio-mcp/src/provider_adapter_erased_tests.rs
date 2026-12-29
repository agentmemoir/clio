// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests a provider import that reaches a stored item whose content
//! an erasure took: the item is skipped and named, and the rest is imported.
//!
//! ## Owns
//! - A provider item over such a row, dry run and live, on both backends
//!
//! ## Does not own
//! - Pull, idempotency and admission (`provider_adapter_tests.rs`)
//! - Security and failure cases (`provider_adapter_edge_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a provider import writes over an erasure.
//!
//! Test-only. Never compiled into production builds.

use super::provider_adapter_tests::{FakeMem0Server, call};
use crate::runtime::{McpOpenOptions, McpState};
use crate::sync_tools::sync_tools_test_support_tests::TempDir;
use clio_store::{ScopedSchema, SubjectEraseSpec, is_erased_content, lock_pg_test};
use serde_json::json;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

const BANK: &str = "provider-erased";
const FIRST: &str = "item-mem0-first";

fn a_pull_keeps_the_erasure(options: &McpOpenOptions) {
    let allow = json!({"provider": {"allow_hosts": ["127.0.0.1"]}});
    let state = McpState::open_with_effective(options, &allow).expect("state");
    let server = FakeMem0Server::spawn_json(json!([
        {"id": "first", "memory": "User prefers concise answers without ceremony.",
         "user_id": "u-1", "categories": ["preferences"]},
        {"id": "second", "memory": "User prefers dark mode for the editor theme.",
         "user_id": "u-2", "categories": ["preferences"]},
    ]));
    let pull = |dry_run: bool, max_items: usize| {
        let args = json!({"provider": "mem0", "bank": BANK, "actor": "harness",
                          "dry_run": dry_run,
                          "options": {"api_base_url": server.url, "max_items": max_items}});
        call(&state, "import_provider", args)
    };
    let stored = pull(false, 1);
    assert_eq!(stored["writes_performed"], json!(1), "{stored}");
    let first = state.store.get_memory_item(BANK, FIRST).unwrap().unwrap();
    state
        .compliance
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: &first.subject_id,
            request_id: "provider-over-erasure",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-06-01T00:00:00Z",
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .unwrap();

    for dry_run in [true, false] {
        let again = pull(dry_run, 10);
        assert_eq!(again["ok"], json!(true), "{again}");
        let report = &again["report"];
        assert_eq!(report["would_skip"], json!(1), "{again}");
        assert_eq!(report["would_create"], json!(1), "{again}");
        assert!(report["notes"].to_string().contains(FIRST), "{again}");
    }
    let read = state.store.get_memory_item(BANK, FIRST).unwrap_err();
    assert!(
        is_erased_content(&*state.store, BANK, FIRST, &read).unwrap(),
        "{read}"
    );
}

#[test]
fn sqlite_pull_keeps_the_erasure_of_a_stored_item() {
    a_pull_keeps_the_erasure(&McpOpenOptions::default());
}

#[test]
fn postgres_pull_keeps_the_erasure_of_a_stored_item() {
    let _guard = lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let keys = TempDir::new("provider-erased");
    a_pull_keeps_the_erasure(&McpOpenOptions {
        backend: "postgres".into(),
        database_url: schema.url().into(),
        kms_path: Some(keys.key()),
        ..McpOpenOptions::default()
    });
}

#[test]
fn skip_notes_say_when_more_exist() {
    let mut notes = Vec::new();
    for n in 0..12 {
        super::push_note(&mut notes, Some(format!("note {n}")));
        super::push_note(&mut notes, None);
    }
    assert_eq!(notes.len(), 10);
    assert_eq!(notes[8], "note 8");
    assert_eq!(notes[9], "(further notes truncated)");
}
