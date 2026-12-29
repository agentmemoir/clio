// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that the close of an older triple, or
//! any record a store refuses, stops neither a push nor a pull.
//!
//! ## Owns
//! - The close of a fact that is open again since a later time, pushed and pulled
//! - A record the apply path refuses on every retry
//! - A server up to v0.4.3, which answers for the whole request
//!
//! ## Does not own
//! - Which edges a close ends in one store (`clio-store`)
//! - The devices and records (`client_feed_queue_fixtures`)
//!
//! ## Boundary
//!
//! Tests here break when one record holds back the others; they never change the push.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::{ApplyEngine, ApplyOutcome, apply_mutation};
use crate::apply_fixtures::{edge, env, item};
use crate::client::client_tests::{paired_cfg, sqlite};
use crate::client::{pull, push};
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres, on_sqlite, serve_keyed, served_at,
};
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_ITEM, OP_INVALIDATE, OP_UPSERT, PushAck, RefusedRow, SyncPayload,
};
use clio_store::{DeadLetterStatus, Store};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// A device that holds one fact twice: ended at [`OLD`], and open since [`RECENT`].
fn holds_a_fact_twice<S: Records>(device: &Device<S>) {
    device.write_triple("t-old", "fact", "2025-12-01T00:00:00Z", Some(OLD));
    device.write_triple("t-open", "fact", RECENT, None);
}

fn open_edge<S: Records>(device: &Device<S>) -> Option<String> {
    let edge = device.store.get_triple(BANK, "t-open").expect("read");
    edge.expect("the open edge").tx_until
}

/// The device is the serving node here, so both backends take the close.
fn an_older_close_does_not_stop_a_push<S: Records>(node: &Device<S>) {
    node.write_triple("t-open", "fact", RECENT, None);
    let server = serve_keyed(&node.store);
    let store = sqlite();
    let sender = Device {
        writer: Arc::clone(&store),
        store,
    };
    sender.write_triple("t-old", "fact", "2025-12-01T00:00:00Z", Some(OLD));
    sender.write_every_kind("other", RECENT);

    let status = sender.push(server.addr());

    assert!(status.refused_rows.is_empty(), "{:?}", status.refused_rows);
    assert_eq!((status.pending_push, sender.queued()), (0, 0));
    let taken = node.store.journal_list_since(BANK, 0, 2000).expect("rows");
    let of = |kind: &str| taken.iter().filter(|row| row.entity_kind == kind).count();
    assert_eq!(of("triple"), 2, "the older close is recorded");
    assert_eq!((of("belief"), of("task"), of("failure")), (1, 1, 1));
    assert_eq!(open_edge(node), None, "the later period stays open");
    server.stop();
}

#[test]
fn sqlite_an_older_close_does_not_stop_a_push() {
    on_sqlite(an_older_close_does_not_stop_a_push);
}

#[test]
fn postgres_an_older_close_does_not_stop_a_push() {
    on_postgres(an_older_close_does_not_stop_a_push);
}

fn an_older_close_does_not_stop_a_pull<S: Records>(device: &Device<S>) {
    let relay = sqlite();
    let server = serve_keyed(&relay);
    holds_a_fact_twice(device);
    device.push(server.addr());
    assert_eq!(served_at(&relay, "triple", OLD), 1, "the close was sent");
    let other = sqlite();
    other
        .create_memory_item(&item(BANK, "i-after", "s1", RECENT, "after"), "agent")
        .expect("item");
    let banks = [BANK.to_owned()];
    push(&paired_cfg("dev-b", &other, server.addr()), &banks).expect("push");

    for _ in 0..2 {
        let status = pull(&device.config(server.addr()), &banks).expect("pull");
        assert_eq!(status[0].dead_letter_open, 0);
    }

    let after = device.store.get_memory_item(BANK, "i-after").expect("read");
    assert!(after.is_some(), "the record after the close arrives");
    assert_eq!(open_edge(device), None, "the later period stays open");
    server.stop();
}

#[test]
fn sqlite_an_older_close_does_not_stop_a_pull() {
    on_sqlite(an_older_close_does_not_stop_a_pull);
}

#[test]
fn postgres_an_older_close_does_not_stop_a_pull() {
    on_postgres(an_older_close_does_not_stop_a_pull);
}

fn a_refused_record_is_quarantined<S: Records>(device: &Device<S>) {
    device.write_item("i-1", "s1", RECENT);
    device.write_item("i-2", "s1", RECENT);
    let engine = ApplyEngine {
        store: device.store.as_ref(),
        sync: device.store.as_ref(),
        device_id: "dev-a".into(),
        kms: None,
        clock: &crate::clock::now_epoch,
        max_envelope_skew_secs: 0,
    };
    let mut heavy = edge(BANK, "e-1", "i-1", "i-2", RECENT);
    heavy.weight = 2.0;
    let heavy = serde_json::to_value(heavy).expect("edge");
    let received = [
        env(
            "m-close",
            BANK,
            ENTITY_KIND_ITEM,
            "i-1",
            OP_INVALIDATE,
            OLD,
            "dev-b",
            json!({}),
        ),
        env(
            "m-edge",
            BANK,
            ENTITY_KIND_ASSOC,
            "e-1",
            OP_UPSERT,
            RECENT,
            "dev-b",
            heavy,
        ),
    ];

    for m in &received {
        let outcome = apply_mutation(&engine, m, "{}").expect("a refusal is no error");
        assert!(
            matches!(outcome, ApplyOutcome::DeadLettered { .. }),
            "{outcome:?}"
        );
    }

    let open = device.store.dead_letter_count(BANK, DeadLetterStatus::Open);
    assert_eq!(open.expect("count"), 2);
    let item = device.store.get_memory_item(BANK, "i-1").expect("read");
    assert_eq!(item.expect("the item").valid_until, None);
}

#[test]
fn sqlite_a_refused_record_is_quarantined() {
    on_sqlite(a_refused_record_is_quarantined);
}

#[test]
fn postgres_a_refused_record_is_quarantined() {
    on_postgres(a_refused_record_is_quarantined);
}

/// The push route of a server up to v0.4.3: it takes the records in order until its
/// store refuses `refused`, and then answers 500 with `code` for the whole request.
struct Released {
    addr: String,
    /// The record ids it took, one entry for each.
    taken: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<usize>>,
}

fn released(refused: &'static str, code: &'static str) -> Released {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address").to_string();
    let (taken, requests) = (Arc::default(), Arc::default());
    let server = Released {
        addr,
        taken: Arc::clone(&taken),
        requests: Arc::clone(&requests),
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            *requests.lock().expect("lock") += 1;
            let payload: SyncPayload = read_payload(&mut stream);
            let mut accepted = Vec::new();
            let mut answer = None;
            for m in payload.mutations {
                if m.entity_id == refused {
                    let message = "push could not be recorded";
                    answer = Some((500, json!({"ok": false, "code": code, "message": message})));
                    break;
                }
                let mut taken: std::sync::MutexGuard<'_, Vec<String>> = taken.lock().expect("lock");
                if !taken.contains(&m.entity_id) {
                    taken.push(m.entity_id);
                }
                accepted.push(m.sync_mutation_id);
            }
            let (status, body) = answer.unwrap_or_else(|| {
                let ack = PushAck {
                    cursor: "c-1".into(),
                    accepted,
                    rejected: Vec::new(),
                    denial_acks: Vec::new(),
                };
                (200, serde_json::to_value(ack).expect("ack"))
            });
            write!(stream, "HTTP/1.1 {status} X\r\n\r\n{body}").expect("answer");
        }
    });
    server
}

pub(super) fn read_payload(stream: &mut impl Read) -> SyncPayload {
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).expect("read");
        request.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&request);
        if let Some((_, body)) = text.split_once("\r\n\r\n")
            && let Ok(payload) = serde_json::from_str(body)
        {
            return payload;
        }
        assert!(read > 0, "the request ended early");
    }
}

fn a_released_server_gets_every_other_record<S: Records>(device: &Device<S>) {
    let server = released("t-old", "invalid_argument");
    holds_a_fact_twice(device);
    device.write_every_kind("other", RECENT);

    let first = device.push(&server.addr);

    let refused = vec![RefusedRow {
        entity_kind: "triple".into(),
        record_id: "t-old".into(),
    }];
    assert_eq!(first.refused_rows, refused, "the push names the record");
    assert_eq!(device.queued(), 1, "only the refused record is left");
    let taken = || server.taken.lock().expect("lock").len();
    // One record of each kind, the other end of the edge, and the carrier items of the
    // three triples.
    assert_eq!(taken(), 12);

    device.write_item("i-next", "s1", OLD);
    let second = device.push(&server.addr);
    assert_eq!(second.refused_rows, refused, "it was sent again");
    assert_eq!((taken(), device.queued()), (13, 1));
}

#[test]
fn sqlite_a_released_server_gets_every_other_record() {
    on_sqlite(a_released_server_gets_every_other_record);
}

#[test]
fn postgres_a_released_server_gets_every_other_record() {
    on_postgres(a_released_server_gets_every_other_record);
}

/// A server that cannot write anything is asked once, not once for each record.
#[test]
fn a_storage_failure_ends_the_push() {
    on_sqlite(|device| {
        let server = released("t-old", "internal");
        holds_a_fact_twice(device);
        device.write_every_kind("other", RECENT);
        let pending = device.queued();

        let banks = [BANK.to_owned()];
        let err = push(&device.config(&server.addr), &banks).expect_err("the push fails");

        assert!(err.message.contains("(500): internal"), "{}", err.message);
        assert_eq!(*server.requests.lock().expect("lock"), 1);
        assert_eq!(device.queued(), pending, "nothing is settled");
    });
}
