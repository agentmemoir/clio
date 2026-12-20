// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the pull page's withholding of an over-bound journal row:
//! the row is not served, its open dead letter is recorded on the store, the
//! cursor moves past it, and the pull continues over the rows after it. It runs
//! on SQLite and on the shared Postgres database.
//!
//! ## Owns
//! - Withholding coverage for `assemble_page` on both storage backends
//! - The end-to-end withholding pull over TCP
//!
//! ## Does not own
//! - The value budget and the byte budget of a page (`server_pull_tests`)
//! - The client-side value bounds (`client_decrypt_tests`, `http_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the withholding rule changes; they never change it.
//!
//! Keep this module focused on the withholding tests.

use super::{REASON_OVER_VALUE_BOUND, assemble_page};
use crate::protocol::{SyncContent, decode_cursor};
use crate::server::server_push_decode::MAX_PUSH_VALUES;
use crate::server::server_tests::{http, mutation, serve, sqlite};
use clio_store::{DeadLetterStatus, DekProvider, LocalDevKms, SyncJournalRow, SyncStore};
use serde_json::json;
use std::sync::Arc;

/// Appends one client-encrypted journal row whose wire mutation carries `content`
/// as plaintext, the shape a released peer stored.
fn append_plain_row<S: SyncStore>(store: &S, bank: &str, mid: &str, content: serde_json::Value) {
    let mut m = mutation(mid, bank, "2026-01-01T00:00:00Z", "g");
    m.content = SyncContent::Plain(content);
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: mid.into(),
            bank_id: bank.into(),
            entity_kind: "item".into(),
            entity_id: format!("i-{mid}"),
            op: "upsert".into(),
            transaction_time: "2026-01-01T00:00:00Z".into(),
            device_id: "dev-a".into(),
            content_hash: format!("h-{mid}"),
            content_sealed: Some(serde_json::to_string(&m).expect("serialize row")),
            client_encrypted: true,
            admission_receipt: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .expect("append row");
}

/// A bank and row ids no other test on a shared database uses.
fn unique_names() -> (String, String, String) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let s = format!("{}-{nanos}", std::process::id());
    (format!("b-{s}"), format!("m-big-{s}"), format!("m-ok-{s}"))
}

/// A row past the value bound is withheld from the page, the cursor moves past
/// it, the row stays in the journal, and an open dead letter records it.
fn withholds_over_bound_row<S: SyncStore>(store: &S, kms: &dyn DekProvider) {
    let (bank, big, ok) = unique_names();
    append_plain_row(store, &bank, &big, json!(vec![0; MAX_PUSH_VALUES]));
    append_plain_row(store, &bank, &ok, json!({ "gist": "ok" }));
    let rows = store.journal_list_since(&bank, 0, 10).expect("list");
    assert_eq!(rows.len(), 2);
    let page = assemble_page(store, kms, &rows, 0).expect("assemble");
    let ids: Vec<&str> = page
        .mutations
        .iter()
        .map(|m| m.sync_mutation_id.as_str())
        .collect();
    assert_eq!(ids, vec![ok.as_str()]);
    assert_eq!(page.last_seq, rows[1].seq);
    assert_eq!(page.consumed, 2);
    assert_eq!(
        store.journal_list_since(&bank, 0, 10).expect("list").len(),
        2
    );
    let open = store
        .dead_letter_list(&bank, DeadLetterStatus::Open, 10)
        .expect("dead letters");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].sync_mutation_id, big);
    assert_eq!(open[0].reason_code, REASON_OVER_VALUE_BOUND);
    // Assembling the same rows again records nothing new.
    assemble_page(store, kms, &rows, 0).expect("assemble again");
    assert_eq!(
        store
            .dead_letter_count(&bank, DeadLetterStatus::Open)
            .expect("count"),
        1
    );
}

#[test]
fn over_bound_row_is_withheld_recorded_and_not_deleted_on_sqlite() {
    let (store, kms) = sqlite();
    withholds_over_bound_row(store.as_ref(), kms.as_ref());
}

#[test]
fn over_bound_row_is_withheld_recorded_and_not_deleted_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = clio_store::PostgresStore::open(&url, Arc::clone(&kms)).expect("postgres");
    withholds_over_bound_row(&store, kms.as_ref());
}

#[test]
fn pull_withholds_an_over_bound_row_and_serves_the_rows_after_it() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    append_plain_row(
        store.as_ref(),
        "b1",
        "m-big",
        json!(vec![0; MAX_PUSH_VALUES]),
    );
    append_plain_row(store.as_ref(), "b1", "m-ok", json!({ "gist": "ok" }));
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sync_mutation_id"], "m-ok");
    assert_eq!(page["has_more"], json!(false));
    let next = page["next_cursor"].as_str().expect("next cursor");
    assert_eq!(decode_cursor(next, "b1").expect("decode"), 2);
    let open = store
        .dead_letter_list("b1", DeadLetterStatus::Open, 10)
        .expect("dead letters");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].sync_mutation_id, "m-big");
    server.stop();
}
