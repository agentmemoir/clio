// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the sync server's pull route over real TCP: commit-ordered
//! paging with the pusher's own seal, resume cursors, the row cap and the
//! serialized byte budget, and a journal row that carries no sealed content.
//!
//! ## Owns
//! - Behavior coverage for the pull route's paging, cursors, page bounds, and
//!   served content
//!
//! ## Does not own
//! - The pull-side denial refusal and the bank guards (`server_denial_tests`)
//! - The push route and the status surface (`server_tests`)
//! - Serve lifecycle and TTL expiry (`server_lifecycle_tests`)
//!
//! ## Boundary
//!
//! Tests here break when pull paging or served content changes; they never
//! change it.
//!
//! Keep this module focused on the pull route's transport tests.

use super::assemble_page;
use crate::envelope_fixtures::{opened_document, seal_own_content};
use crate::http::MAX_RESPONSE_VALUES;
use crate::protocol::{REASON_OVER_VALUE_BOUND, SyncContent, decode_cursor};
use crate::server::server_push_decode::MAX_PUSH_VALUES;
use crate::server::server_tests::{http, mutation, push_body, serve, sqlite};
use clio_store::{DeadLetterStatus, DekProvider, LocalDevKms, SyncJournalRow, SyncStore};
use clio_types::json_value_bound;
use serde_json::json;
use std::sync::Arc;

#[test]
fn pull_returns_commit_ordered_pages_and_decrypts_server_seal() {
    let (server, _store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    let m1 = seal_own_content(mutation("m-1", "b1", "2026-01-01T00:00:00Z", "first"));
    let m2 = seal_own_content(mutation("m-2", "b1", "2026-01-01T01:00:00Z", "second"));
    let (status, _) = http(
        &addr,
        "POST",
        "/sync/push",
        Some("t1"),
        Some(&push_body("b1", &[m1, m2])),
    );
    assert_eq!(status, 200);
    let req = json!({ "bank": "b1", "cursor": "", "limit": 1 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200);
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sync_mutation_id"], "m-1");
    // The page carries the pusher's own seal, which a blind relay never read.
    assert_eq!(opened_document(&rows[0])["gist"], "first");
    assert_eq!(page["has_more"], json!(true));
    let next = page["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_owned();
    assert_eq!(decode_cursor(&next, "b1").expect("decode"), 1);
    let req = json!({ "bank": "b1", "cursor": next, "limit": 1 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200);
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sync_mutation_id"], "m-2");
    // has_more is `rows.len() >= limit`, so a full page reports true.
    assert_eq!(page["has_more"], json!(true));
    // Past-the-end page repeats the resume cursor with no rows.
    let next = page["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_owned();
    let req = json!({ "bank": "b1", "cursor": next, "limit": 1 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200);
    let rows = page["mutations"].as_array().expect("rows");
    assert!(rows.is_empty(), "{rows:?}");
    server.stop();
}

#[test]
fn pull_clamps_an_excessive_limit_to_one_bounded_page() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    for n in 0..=crate::PULL_PAGE_LIMIT {
        store
            .journal_append(&SyncJournalRow {
                seq: 0,
                sync_mutation_id: format!("m-{n}"),
                bank_id: "b1".into(),
                entity_kind: "item".into(),
                entity_id: format!("i-{n}"),
                op: "upsert".into(),
                transaction_time: "2026-01-01T00:00:00Z".into(),
                device_id: "dev-a".into(),
                content_hash: format!("h{n}"),
                content_sealed: None,
                client_encrypted: false,
                admission_receipt: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .expect("append unsealed");
    }
    // An excessive request is served one bounded page, never the whole journal.
    let req = json!({ "bank": "b1", "cursor": "", "limit": 1_000_000usize });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), crate::PULL_PAGE_LIMIT);
    assert_eq!(page["has_more"], json!(true));
    // The returned cursor is the last returned sequence, and a client can page
    // past the cap with it instead of repeating the same page.
    let next = page["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_owned();
    assert_eq!(
        decode_cursor(&next, "b1").expect("decode"),
        i64::try_from(crate::PULL_PAGE_LIMIT).expect("page limit fits i64")
    );
    let req = json!({ "bank": "b1", "cursor": next, "limit": 1_000_000usize });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "one row past the cap: {rows:?}");
    assert_eq!(rows[0]["sync_mutation_id"], "m-200");
    assert_eq!(page["has_more"], json!(false));
    // A zero limit still advances one row instead of looping on an empty page.
    let req = json!({ "bank": "b1", "cursor": "", "limit": 0 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(page["has_more"], json!(true));
    server.stop();
}

#[test]
fn pull_survives_unsealed_journal_row_without_http_500() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    // A KMS-less writer journals routing metadata with no sealed content.
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: "m-unsealed".into(),
            bank_id: "b1".into(),
            entity_kind: "item".into(),
            entity_id: "i-1".into(),
            op: "upsert".into(),
            transaction_time: "2026-01-01T00:00:00Z".into(),
            device_id: "dev-a".into(),
            content_hash: "h1".into(),
            content_sealed: None,
            client_encrypted: false,
            admission_receipt: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .expect("append unsealed");
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "unsealed row must not 500 the pull: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sync_mutation_id"], "m-unsealed");
    assert_eq!(rows[0]["content"]["mode"], "plain");
    assert_eq!(rows[0]["content"]["data"], json!({}));
    server.stop();
}

#[test]
fn pull_holds_a_page_within_the_byte_budget_and_resumes_past_it() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    // One client-encrypted row alone exceeds the page byte budget.
    let big = mutation(
        "m-big",
        "b1",
        "2026-01-01T00:00:00Z",
        &"x".repeat(5 * 1024 * 1024),
    );
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: "m-big".into(),
            bank_id: "b1".into(),
            entity_kind: "item".into(),
            entity_id: "i-big".into(),
            op: "upsert".into(),
            transaction_time: "2026-01-01T00:00:00Z".into(),
            device_id: "dev-a".into(),
            content_hash: "h-big".into(),
            content_sealed: Some(serde_json::to_string(&big).expect("serialize big row")),
            client_encrypted: true,
            admission_receipt: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .expect("append big row");
    for n in 0..3 {
        store
            .journal_append(&SyncJournalRow {
                seq: 0,
                sync_mutation_id: format!("m-small-{n}"),
                bank_id: "b1".into(),
                entity_kind: "item".into(),
                entity_id: format!("i-small-{n}"),
                op: "upsert".into(),
                transaction_time: "2026-01-01T00:00:00Z".into(),
                device_id: "dev-a".into(),
                content_hash: format!("hs{n}"),
                content_sealed: None,
                client_encrypted: false,
                admission_receipt: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .expect("append small row");
    }
    // The large row is kept (a page must always advance) and the budget stops
    // the page before the small rows, which the cursor still reaches.
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "byte budget must stop after the large row");
    assert_eq!(rows[0]["sync_mutation_id"], "m-big");
    assert_eq!(page["has_more"], json!(true));
    let next = page["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_owned();
    assert_eq!(decode_cursor(&next, "b1").expect("decode"), 1);
    let req = json!({ "bank": "b1", "cursor": next, "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 3, "small rows must not be dropped: {rows:?}");
    assert_eq!(page["has_more"], json!(false));
    server.stop();
}

/// Rows of many small values are held within the push value bound, so a page
/// stays within the bound a client judges the response by.
#[test]
fn pull_holds_a_page_within_the_value_budget() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    for n in 0..3 {
        let mid = format!("m-many-{n}");
        let mut m = mutation(&mid, "b1", "2026-01-01T00:00:00Z", "g");
        m.content = SyncContent::Plain(json!(vec![0; MAX_PUSH_VALUES * 3 / 4]));
        store
            .journal_append(&SyncJournalRow {
                seq: 0,
                sync_mutation_id: mid.clone(),
                bank_id: "b1".into(),
                entity_kind: "item".into(),
                entity_id: format!("i-many-{n}"),
                op: "upsert".into(),
                transaction_time: "2026-01-01T00:00:00Z".into(),
                device_id: "dev-a".into(),
                content_hash: format!("hm{n}"),
                content_sealed: Some(serde_json::to_string(&m).expect("serialize row")),
                client_encrypted: true,
                admission_receipt: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .expect("append row");
    }
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused");
    let rows = page["mutations"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "the value budget must stop after one row");
    assert_eq!(page["has_more"], json!(true));
    let bytes = serde_json::to_vec(&page).expect("serialize page");
    assert!(json_value_bound(&bytes) <= MAX_RESPONSE_VALUES);
    server.stop();
}

#[test]
fn pull_skips_a_row_an_erasure_blanked_and_moves_the_cursor_past_it() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    for (n, sealed) in [
        (1, Some(clio_store::ERASED_SYNC_PAYLOAD)),
        (2, None),
        (3, Some(clio_store::ERASED_SYNC_PAYLOAD)),
    ] {
        store
            .journal_append(&SyncJournalRow {
                seq: 0,
                sync_mutation_id: format!("m-{n}"),
                bank_id: "b1".into(),
                entity_kind: "item".into(),
                entity_id: format!("i-{n}"),
                op: "upsert".into(),
                transaction_time: "2026-01-01T00:00:00Z".into(),
                device_id: "dev-a".into(),
                content_hash: format!("h{n}"),
                content_sealed: sealed.map(str::to_owned),
                client_encrypted: false,
                admission_receipt: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .expect("append");
    }
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 200, "pull refused: {page}");
    let rows = page["mutations"].as_array().expect("rows");
    let ids: Vec<&str> = rows
        .iter()
        .map(|r| r["sync_mutation_id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["m-2"], "erased rows are not served as plaintext rows");
    assert_eq!(page["has_more"], json!(false));
    let next = page["next_cursor"].as_str().expect("next cursor");
    assert_eq!(
        decode_cursor(next, "b1").expect("decode"),
        3,
        "the cursor moves past the erased rows"
    );
}

#[test]
fn pull_refuses_an_unauthorized_bank_and_a_cipher_row_without_ciphertext() {
    let (server, store) = serve(&["b1"], Some("t1"), false, None, None);
    let addr = server.addr().to_owned();
    let req = json!({ "bank": "other", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_eq!(status, 403, "{page}");
    store
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: "m-empty".into(),
            bank_id: "b1".into(),
            entity_kind: "item".into(),
            entity_id: "i-1".into(),
            op: "upsert".into(),
            transaction_time: "2026-01-01T00:00:00Z".into(),
            device_id: "dev-a".into(),
            content_hash: "h1".into(),
            content_sealed: None,
            client_encrypted: true,
            admission_receipt: None,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .expect("append");
    let req = json!({ "bank": "b1", "cursor": "", "limit": 10 });
    let (status, page) = http(&addr, "POST", "/sync/pull", Some("t1"), Some(&req));
    assert_ne!(
        status, 200,
        "a cipher row with no ciphertext is not served: {page}"
    );
    server.stop();
}

#[test]
fn a_denied_bank_is_forbidden_and_an_unreadable_authority_is_a_server_error() {
    let status = |code| super::pull_refusal_status(&clio_types::AmError::new(code, "refused"));
    assert_eq!(status(clio_types::ErrorCode::ErasedSubject), 403);
    assert_eq!(status(clio_types::ErrorCode::Internal), 500);
}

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
