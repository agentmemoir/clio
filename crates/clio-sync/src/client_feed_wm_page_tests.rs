// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests how a push moves the watermark of the item kind past a
//! page: to the last row the page returned, in the order the feed selects by,
//! so no returned row is selected again and the next page starts after it,
//! also when close stamps (`tx_until`) lie above the change stamps. A row written
//! between the page read and that move is sent again.
//!
//! ## Owns
//! - Behavior coverage for the page advance of the item kind
//!
//! ## Does not own
//! - Page-full drain and stamp-tie coverage (`client_feed_wm_tests`)
//! - Feed SQL resume semantics (`clio-store` sync feed tests)
//!
//! ## Boundary
//!
//! Tests here break when the page-complete advance changes; they never change
//! it.
//!
//! Keep this module focused on the page advance of the cursor.

use crate::client::client_tests::{item, paired_cfg, serve, sqlite};
use crate::client::push;
use crate::client_feed::client_feed_refusal_tests::read_payload;
use crate::client_feed::kind_watermark;
use crate::client_feed_queue_fixtures::{self as queue, Device, Records};
use crate::protocol::{PushAck, SyncPayload, encode_watermark};
use clio_store::{CorrectionSpec, SqliteStore, Store, SyncStore};
use std::collections::BTreeSet;
use std::io::Write;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const BANK: &str = "bpage";

/// Seed one plain item on `store`.
fn seed(store: &Arc<SqliteStore>, bank: &str, id: &str, stamp: &str) {
    store
        .create_memory_item(&item(bank, id, "s1", stamp, "g"), "actor")
        .expect("create item");
}

/// Close `prior` with a correction stamped at `stamp`. A correction whose
/// stamp is not after the prior's own start makes the store's close stamp
/// (`tx_until`) land one second above `updated_at`, which is the state the
/// item feed's OR over `tx_until` selects on and the ordering stamp does not
/// cover.
fn close_prior(store: &Arc<SqliteStore>, bank: &str, prior: &str, new_id: &str, stamp: &str) {
    let mut corrected = item(bank, new_id, "s1", stamp, "corrected");
    corrected.tx_from = stamp.to_owned();
    store
        .correct_item(&CorrectionSpec {
            bank_id: bank.to_owned(),
            prior_item_id: prior.to_owned(),
            new_item: corrected,
            reason: "the gist was wrong".to_owned(),
            actor: "user".to_owned(),
            timestamp: stamp.to_owned(),
        })
        .expect("correct the prior item");
}

/// An item whose `tx_until` is post-dated is pushed once and not again: the
/// cursor passes the close, not only the earlier change of the row.
#[test]
fn a_post_dated_item_close_is_pushed_once_and_not_again() {
    let (server, srv, _kms) = serve(&[BANK]);
    let addr = server.addr().to_owned();
    let a = sqlite();
    let cfg_a = paired_cfg("dev-a", &a, &addr);
    seed(&a, BANK, "i-prior", "2026-01-01T00:00:00Z");
    close_prior(&a, BANK, "i-prior", "i-new", "2026-01-01T00:00:00Z");

    push(&cfg_a, &[BANK.to_owned()]).expect("push page 1");
    let rows = srv.journal_list_since(BANK, 0, 50).unwrap();
    let mut sent: Vec<(String, String)> = rows
        .iter()
        .map(|r| (r.entity_id.clone(), r.op.clone()))
        .collect();
    sent.sort();
    assert_eq!(
        sent,
        vec![
            ("i-new".to_owned(), "upsert".to_owned()),
            ("i-prior".to_owned(), "invalidate".to_owned()),
        ],
        "both the close and the corrected row ship once"
    );
    assert_eq!(
        crate::client::sync_status(&cfg_a, &[BANK.to_owned()])
            .expect("status")
            .banks[0]
            .pending_push,
        0,
        "the post-dated close must not be selected again after it shipped"
    );

    // The second push sends nothing: the cursor already passed the close.
    push(&cfg_a, &[BANK.to_owned()]).expect("push page 2");
    assert_eq!(
        srv.journal_list_since(BANK, 0, 50).unwrap().len(),
        rows.len(),
        "the shipped close is not re-sent"
    );
    assert_eq!(
        crate::client::sync_status(&cfg_a, &[BANK.to_owned()])
            .expect("status")
            .banks[0]
            .pending_push,
        0
    );
    server.stop();
}

/// A page that is not full advances past every row it returned: the cursor
/// lands on the highest store stamp the item predicate compares, and the same
/// feed read with that cursor returns nothing.
#[test]
fn a_not_full_page_advances_past_every_returned_row() {
    let (server, _srv, _kms) = serve(&[BANK]);
    let addr = server.addr().to_owned();
    let a = sqlite();
    let cfg_a = paired_cfg("dev-a", &a, &addr);
    seed(&a, BANK, "i-a", "2026-01-01T00:00:01Z");
    seed(&a, BANK, "i-b", "2026-01-01T00:00:02Z");
    seed(&a, BANK, "i-prior", "2026-01-01T00:00:09Z");
    close_prior(&a, BANK, "i-prior", "i-new", "2026-01-01T00:00:09Z");

    push(&cfg_a, &[BANK.to_owned()]).expect("push the page");
    let cursor = kind_watermark(&cfg_a, BANK, "item").expect("item cursor");
    assert_eq!(
        cursor, "2026-01-01T00:00:10Z\u{1f}i-prior",
        "the cursor is the page's highest store stamp, in store text"
    );
    assert!(
        a.feed_items(BANK, &cursor, crate::PULL_PAGE_LIMIT)
            .expect("feed with the new cursor")
            .is_empty(),
        "no returned row is selected by the advanced cursor"
    );
    assert_eq!(
        crate::client::sync_status(&cfg_a, &[BANK.to_owned()])
            .expect("status")
            .banks[0]
            .pending_push,
        0
    );
    server.stop();
}

/// A full page advances only to its last returned row, so the remaining rows
/// stay pending and the next push resumes there.
#[test]
fn a_full_page_advances_only_to_its_last_row() {
    let (server, _srv, _kms) = serve(&[BANK]);
    let addr = server.addr().to_owned();
    let a = sqlite();
    let cfg_a = paired_cfg("dev-a", &a, &addr);
    let n = crate::PULL_PAGE_LIMIT + 3;
    for i in 0..n {
        seed(
            &a,
            BANK,
            &format!("i-{i:03}"),
            &format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60),
        );
    }

    push(&cfg_a, &[BANK.to_owned()]).expect("push the full page");
    let cursor = kind_watermark(&cfg_a, BANK, "item").expect("item cursor");
    assert_eq!(
        cursor, "2026-01-01T00:03:19Z\u{1f}i-199",
        "a full page advances to its last row, not past the page"
    );
    let queued: Vec<String> = a
        .feed_items(BANK, &cursor, crate::PULL_PAGE_LIMIT)
        .expect("feed with the new cursor")
        .into_iter()
        .map(|r| r.entity_id)
        .collect();
    assert_eq!(
        queued,
        vec!["i-200".to_owned(), "i-201".to_owned(), "i-202".to_owned()],
        "rows after the page still await the next push"
    );
    server.stop();
}

/// More than a page of closes that end after the position goes out, and so does
/// an item written afterwards with a time behind the closes.
fn a_page_of_closes_ahead_does_not_stall<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[queue::BANK]);
    let ids: Vec<String> = (0..crate::PULL_PAGE_LIMIT + 5)
        .map(|i| format!("i-{i:03}"))
        .collect();
    for id in &ids {
        device.write_item(id, "s1", queue::RECENT);
    }
    device.push(server.addr());
    assert_eq!(device.push(server.addr()).pending_push, 0, "the items");

    let end = "2026-06-01T00:00:00Z";
    for id in &ids {
        device
            .writer
            .invalidate_item(queue::BANK, id, end, end, None, "agent")
            .expect("close");
    }
    device.push(server.addr());
    assert_eq!(device.push(server.addr()).pending_push, 0, "the closes");
    device.write_item("late", "s1", "2026-05-01T00:00:00Z");
    assert_eq!(device.push(server.addr()).pending_push, 0, "the late item");

    let rows = queue::served(&relay);
    let closed: BTreeSet<&str> = rows
        .iter()
        .filter(|row| row.op == "invalidate")
        .map(|row| row.entity_id.as_str())
        .collect();
    assert_eq!(closed.len(), ids.len(), "every close reaches the server");
    assert!(rows.iter().any(|row| row.entity_id == "late"));
    server.stop();
}

#[test]
fn a_page_of_closes_ahead_does_not_stall_on_sqlite() {
    queue::on_sqlite(a_page_of_closes_ahead_does_not_stall);
}

#[test]
fn a_page_of_closes_ahead_does_not_stall_on_postgres() {
    queue::on_postgres(a_page_of_closes_ahead_does_not_stall);
}

/// The id and op of each record a server took.
type Taken = Arc<Mutex<Vec<(String, String)>>>;

/// A server that takes every record of each push. It runs `during` on each request, so
/// between the read of the pages and their settlement.
fn server_with_a_writer(mut during: impl FnMut(&SyncPayload) + Send + 'static) -> (String, Taken) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address").to_string();
    let taken = Taken::default();
    let record = Arc::clone(&taken);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let payload = read_payload(&mut stream);
            during(&payload);
            let mut accepted = Vec::new();
            for sent in payload.mutations {
                record.lock().expect("lock").push((sent.entity_id, sent.op));
                accepted.push(sent.sync_mutation_id);
            }
            let ack = PushAck {
                cursor: "c-1".into(),
                accepted,
                rejected: Vec::new(),
                denial_acks: Vec::new(),
            };
            let body = serde_json::to_value(ack).expect("ack");
            write!(stream, "HTTP/1.1 200 X\r\n\r\n{body}").expect("answer");
        }
    });
    (addr, taken)
}

/// Write `gist` into the item `i-gist`, with the same change stamp on every call.
fn edit_gist(writer: &impl Store, gist: &str) {
    let edited = item(queue::BANK, "i-gist", "s1", "2026-04-01T00:00:00Z", gist);
    writer.update_memory_item(&edited, "agent").expect("update");
}

/// A write that lands between the read of a page and its settlement is sent, also when
/// it leaves the feed stamp of the row where it was: a discard of an item closed ahead,
/// and an update that has the change stamp of the one before it.
fn a_write_during_a_push_is_sent<S: Records>(device: &Device<S>) {
    let writer = Arc::clone(&device.writer);
    let (addr, taken) = server_with_a_writer(move |payload| {
        // The push that reads the close has both rows in its page.
        if payload.mutations.iter().any(|sent| sent.op == "invalidate") {
            writer
                .discard_item(queue::BANK, "i-end", "outdated", queue::RECENT, "agent")
                .expect("discard");
            edit_gist(writer.as_ref(), "third");
        }
    });
    device.write_item("i-end", "s1", queue::RECENT);
    device.write_item("i-gist", "s1", queue::RECENT);
    device.push(&addr);

    let end = "2999-01-01T00:00:00Z";
    device
        .writer
        .invalidate_item(queue::BANK, "i-end", end, end, None, "agent")
        .expect("close");
    edit_gist(device.writer.as_ref(), "second");
    device.push(&addr);
    assert_eq!(device.queued(), 2, "the discard and the last update");

    taken.lock().expect("lock").clear();
    device.push(&addr);
    let mut sent = taken.lock().expect("lock").clone();
    sent.sort();
    let expected = [("i-end", "discard"), ("i-gist", "upsert")];
    assert_eq!(
        sent,
        expected.map(|(id, op)| (id.to_owned(), op.to_owned()))
    );
    assert_eq!(device.queued(), 0);
}

#[test]
fn a_write_during_a_push_is_sent_on_sqlite() {
    queue::on_sqlite(a_write_during_a_push_is_sent);
}

#[test]
fn a_write_during_a_push_is_sent_on_postgres() {
    queue::on_postgres(a_write_during_a_push_is_sent);
}

/// The pre-encoded sentinel is what an empty cursor body carries, so a
/// first push reads the whole bank. Guards the fixture the cases above assume.
#[test]
fn an_empty_bank_starts_from_the_sentinel_body() {
    let a = sqlite();
    let cfg_a = paired_cfg("dev-a", &a, "127.0.0.1:1");
    seed(&a, BANK, "i-only", "2026-01-01T00:00:00Z");
    let since = kind_watermark(&cfg_a, BANK, "item").expect("item cursor");
    assert_eq!(
        encode_watermark(BANK, &since),
        encode_watermark(BANK, "1970-01-01T00:00:00Z\u{1f}"),
        "an unset kind starts from the empty-watermark sentinel"
    );
}
