// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the pull page's journal read: it stops at the page byte
//! budget on the stored payload, so one pull holds at most that budget plus one
//! row, and `has_more` still reports the rows the read left behind.
//!
//! ## Owns
//! - Coverage for `read_page` and the `has_more` of a read the byte budget
//!   stopped
//!
//! ## Does not own
//! - The served page's byte and value budgets (`server_pull_tests`)
//! - Withholding an over-bound row (`server_pull_withhold_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the pull read bound changes; they never change it.
//!
//! Keep this module focused on the pull read bound.

use super::read_page;
use crate::PULL_RESPONSE_BYTE_BUDGET;
use crate::protocol::{SyncContent, decode_cursor};
use crate::server::server_tests::{http, mutation, sqlite};
use crate::server::{SyncServer, SyncServerOptions, sync_serve};
use clio_store::{DekProvider, SqliteStore, SyncJournalRow, SyncStore};
use serde_json::json;
use std::sync::Arc;

/// A loopback dev server over `store` and the `kms` that sealed its rows.
fn serve_dev(store: &Arc<SqliteStore>, kms: Arc<dyn DekProvider>) -> SyncServer {
    sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: store.clone(),
        sync: store.clone(),
        kms,
        banks: vec!["b1".into()],
        token_file: None,
        dev_mode: true,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: None,
        tls: None,
    })
    .expect("serve")
}

/// One journal row with routing fields set and the payload left to the caller.
fn row(bank: &str, mid: &str) -> SyncJournalRow {
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: mid.into(),
        bank_id: bank.into(),
        entity_kind: "item".into(),
        entity_id: format!("i-{mid}"),
        op: "upsert".into(),
        transaction_time: "2026-01-01T00:00:00Z".into(),
        device_id: "dev-a".into(),
        content_hash: format!("h-{mid}"),
        content_sealed: None,
        client_encrypted: false,
        admission_receipt: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        copy_owner: None,
    }
}

/// One client-encrypted row whose stored bytes are `size` long or a little more.
fn append_large_row<S: SyncStore>(store: &S, bank: &str, mid: &str, size: usize) {
    let mut m = mutation(mid, bank, "2026-01-01T00:00:00Z", "g");
    m.content = SyncContent::Plain(json!("x".repeat(size)));
    let mut r = row(bank, mid);
    r.content_sealed = Some(serde_json::to_string(&m).expect("serialize row"));
    r.client_encrypted = true;
    store.journal_append(&r).expect("append row");
}

/// One row this node's KMS sealed, with `size` bytes of JSON content.
fn append_server_sealed_row<S: SyncStore>(
    store: &S,
    kms: &dyn DekProvider,
    bank: &str,
    mid: &str,
    size: usize,
) {
    let content = serde_json::to_vec(&json!("y".repeat(size))).expect("content");
    let slot = clio_store::bank_slot(kms, bank).expect("bank slot");
    let row_id = clio_store::composite_row_id(&[bank, mid]);
    let envelope = kms
        .encrypt("journal.content", &row_id, &slot, &content)
        .expect("seal");
    let mut r = row(bank, mid);
    r.content_sealed = Some(serde_json::to_string(&envelope).expect("envelope"));
    store.journal_append(&r).expect("append row");
}

/// Rows each larger than half the budget: a full-limit read stops at the
/// budget, so it holds at most the budget plus one row, not every row.
#[test]
fn the_pull_read_stops_at_the_byte_budget() {
    let (store, _kms) = sqlite();
    for n in 0..6 {
        append_large_row(
            store.as_ref(),
            "b1",
            &format!("m-{n}"),
            PULL_RESPONSE_BYTE_BUDGET / 2 + 1,
        );
    }
    let rows = read_page(store.as_ref(), "b1", 0, crate::PULL_PAGE_LIMIT).expect("read");
    let bytes: usize = rows.iter().map(SyncJournalRow::stored_bytes).sum();
    assert_eq!(
        rows.len(),
        2,
        "the read stops after the row that reaches the budget"
    );
    let largest = rows
        .iter()
        .map(SyncJournalRow::stored_bytes)
        .max()
        .unwrap_or(0);
    assert!(
        bytes < PULL_RESPONSE_BYTE_BUDGET + largest,
        "the read holds at most the budget plus one row: {bytes} bytes"
    );
    // A row past the budget alone is still read, so the page advances.
    let rows = read_page(store.as_ref(), "b1", 1, 1).expect("read");
    assert_eq!(rows.len(), 1);
}

/// Server-sealed rows store more bytes than they serve, so the read can stop at
/// the byte budget while every read row fits the page. The page still reports
/// `has_more`, and the next page serves the rest.
#[test]
fn a_read_the_byte_budget_stopped_reports_more_rows() {
    let (store, kms) = sqlite();
    for n in 0..5 {
        append_server_sealed_row(
            store.as_ref(),
            kms.as_ref(),
            "b1",
            &format!("m-{n}"),
            1024 * 1024,
        );
    }
    let server = serve_dev(&store, kms);
    let addr = server.addr().to_owned();
    let req = json!({ "bank": "b1", "cursor": "", "limit": 200 });
    let (status, page) = http(&addr, "POST", "/sync/pull", None, Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let first = page["mutations"].as_array().expect("rows").len();
    assert!(
        first > 0 && first < 5,
        "the first page stops at the budget: {first}"
    );
    assert_eq!(page["has_more"], json!(true), "rows remain past the read");
    let next = page["next_cursor"].as_str().expect("cursor").to_owned();
    assert_eq!(
        decode_cursor(&next, "b1").expect("decode"),
        i64::try_from(first).expect("seq")
    );
    let req = json!({ "bank": "b1", "cursor": next, "limit": 200 });
    let (status, page) = http(&addr, "POST", "/sync/pull", None, Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    assert_eq!(page["mutations"].as_array().expect("rows").len(), 5 - first);
    assert_eq!(page["has_more"], json!(false));
    server.stop();
}
