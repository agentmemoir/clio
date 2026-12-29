// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a push sends every record, also one
//! whose change stamp is older than the push position.
//!
//! ## Owns
//! - Records of every kind written with an older time after a push
//! - The refused row: queued, named, and in the way of nothing
//! - Open triples: not pending, and in the way of no close
//! - Erasure, a repeated answer, and writes that run while a push runs
//!
//! ## Does not own
//! - The settlement of the queue inside one transaction (`clio-store`)
//! - The devices and records (`client_feed_queue_fixtures`)
//!
//! ## Boundary
//!
//! Tests here break when a push leaves a record behind; they never change the push.
//!
//! Keep this module focused on what reaches the serving node.

use crate::client::client_tests::{paired_cfg, serve, serve_within, sqlite};
use crate::client::pull;
use crate::client_feed_queue_fixtures::{
    BANK, DATED, Device, OLD, RECENT, Records, on_postgres, on_sqlite, served, served_at,
};
use crate::protocol::RefusedRow;
use clio_store::{BeliefStore, HistoryStore, PushSettlement, Store, SubjectEraseSpec};
use clio_types::{ConfidenceEntry, SourceType};

/// A device that has pushed one record of every kind, all at [`RECENT`].
fn after_a_push<S: Records>(device: &Device<S>, addr: &str) {
    device.write_every_kind("first", RECENT);
    assert_eq!(device.push(addr).pending_push, 0, "the first push drains");
    assert_eq!(
        device.queued(),
        0,
        "no record is older than an unset position"
    );
}

fn an_older_record_of_every_kind_is_sent<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    after_a_push(device, server.addr());
    let before = served(&relay).len();

    device.write_every_kind("older", OLD);
    assert!(device.queued() > 0, "the older records are queued");
    let status = device.push(server.addr());

    for (_, wire) in DATED {
        // The item kind also carries the other end of the edge and the carrier item
        // of the triple.
        let expected = if wire == "item" { 3 } else { 1 };
        assert_eq!(served_at(&relay, wire, OLD), expected, "{wire} rows");
    }
    // One of each dated kind, those two items, and the two persona records.
    assert_eq!(served(&relay).len(), before + 10);
    assert_eq!((status.pending_push, device.queued()), (0, 0));
    assert!(status.refused_rows.is_empty(), "{:?}", status.refused_rows);
    device.push(server.addr());
    assert_eq!(
        served(&relay).len(),
        before + 10,
        "a sent record leaves the queue"
    );

    let third = sqlite();
    pull(
        &paired_cfg("dev-c", &third, server.addr()),
        &[BANK.to_owned()],
    )
    .expect("pull");
    let item = third.get_memory_item(BANK, "older-item").expect("read");
    assert_eq!(item.expect("the older item").created_at, OLD);
    assert!(
        third
            .get_assoc_edge(BANK, "older-edge")
            .expect("read")
            .is_some()
    );
    assert!(
        third
            .get_belief(BANK, "older-belief")
            .expect("read")
            .is_some()
    );
    assert!(third.get_task(BANK, "older-task").expect("read").is_some());
    assert!(
        third
            .get_failure(BANK, "older-failure")
            .expect("read")
            .is_some()
    );
    server.stop();
}

#[test]
fn sqlite_an_older_record_of_every_kind_is_sent() {
    on_sqlite(an_older_record_of_every_kind_is_sent);
}

#[test]
fn postgres_an_older_record_of_every_kind_is_sent() {
    on_postgres(an_older_record_of_every_kind_is_sent);
}

fn an_older_confidence_entry_sends_its_belief_again<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    device.write_belief("b-1", RECENT);
    device.push(server.addr());
    assert_eq!(served_at(&relay, "belief", RECENT), 1);

    let older = ConfidenceEntry::new(OLD, 0.4, "ev-old", SourceType::UserStated).expect("entry");
    device
        .writer
        .append_confidence(BANK, "b-1", &older, "agent")
        .expect("append");
    let status = device.push(server.addr());

    // The change stamp did not move, so both rows carry it.
    assert_eq!(served_at(&relay, "belief", RECENT), 2);
    assert_eq!((status.pending_push, device.queued()), (0, 0));
    server.stop();
}

#[test]
fn sqlite_an_older_confidence_entry_sends_its_belief_again() {
    on_sqlite(an_older_confidence_entry_sends_its_belief_again);
}

#[test]
fn postgres_an_older_confidence_entry_sends_its_belief_again() {
    on_postgres(an_older_confidence_entry_sends_its_belief_again);
}

fn a_refused_row_stays_queued_and_holds_nothing_back<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve_within(&[BANK], Some(300));
    let now = crate::clock::now_utc();
    device.write_item("i-old", "s1", OLD);
    device.write_item("i-new", "s1", &now);
    let refused = vec![RefusedRow {
        entity_kind: "item".into(),
        record_id: "i-old".into(),
    }];

    let first = device.push(server.addr());
    assert_eq!(
        first.refused_rows, refused,
        "the push names the refused row"
    );
    assert_eq!(first.pending_push, 1, "only the refused row is left");
    assert_eq!((served(&relay).len(), device.queued()), (1, 1));

    device.write_item("i-next", "s1", &now);
    let second = device.push(server.addr());
    assert_eq!(second.refused_rows, refused, "it was sent again");
    assert_eq!((served(&relay).len(), device.queued()), (2, 1));
    server.stop();

    let (server, relay, _kms) = serve(&[BANK]);
    let accepted = device.push(server.addr());
    assert_eq!(
        served_at(&relay, "item", OLD),
        1,
        "a server without the limit"
    );
    assert_eq!((accepted.pending_push, device.queued()), (0, 0));
    assert!(
        accepted.refused_rows.is_empty(),
        "{:?}",
        accepted.refused_rows
    );
    server.stop();
}

#[test]
fn sqlite_a_refused_row_stays_queued_and_holds_nothing_back() {
    on_sqlite(a_refused_row_stays_queued_and_holds_nothing_back);
}

#[test]
fn postgres_a_refused_row_stays_queued_and_holds_nothing_back() {
    on_postgres(a_refused_row_stays_queued_and_holds_nothing_back);
}

/// A stamp no clock reading can place is refused on this device, before the server
/// sees the record.
fn a_queued_record_that_cannot_be_packaged_waits<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    device.write_item("i-first", "s1", RECENT);
    device.push(server.addr());
    device.write_item("i-unplaceable", "s1", "1 January 2026");
    device.write_item("i-old", "s1", OLD);
    assert_eq!(device.queued(), 2);

    let status = device.push(server.addr());
    assert_eq!(served_at(&relay, "item", OLD), 1);
    assert_eq!((status.pending_push, device.queued()), (1, 1));
    assert!(status.refused_rows.is_empty(), "the server refused nothing");
    server.stop();
}

#[test]
fn sqlite_a_queued_record_that_cannot_be_packaged_waits() {
    on_sqlite(a_queued_record_that_cannot_be_packaged_waits);
}

#[test]
fn postgres_a_queued_record_that_cannot_be_packaged_waits() {
    on_postgres(a_queued_record_that_cannot_be_packaged_waits);
}

/// An item from the ciphertext bundle of another device waits, on both sides of the
/// position, and the records around it go out.
fn an_item_this_device_cannot_open_holds_nothing_back<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    device.write_item("i-first", "s1", RECENT);
    device.push(server.addr());
    device.write_unopenable_item("i-older-sealed", OLD);
    device.write_unopenable_item("i-newer-sealed", "2026-03-02T00:00:00Z");
    device.write_item("i-old", "s1", OLD);
    device.write_item("i-last", "s1", "2026-03-03T00:00:00Z");

    for _ in 0..2 {
        let status = device.push(server.addr());
        assert_eq!(served(&relay).len(), 3, "the three readable items");
        assert_eq!((status.pending_push, device.queued()), (2, 2));
        assert!(status.refused_rows.is_empty(), "the server refused nothing");
    }
    server.stop();
}

#[test]
fn sqlite_an_item_this_device_cannot_open_holds_nothing_back() {
    on_sqlite(an_item_this_device_cannot_open_holds_nothing_back);
}

#[test]
fn postgres_an_item_this_device_cannot_open_holds_nothing_back() {
    on_postgres(an_item_this_device_cannot_open_holds_nothing_back);
}

fn an_erased_record_is_not_sent<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    device.write_item("i-first", "s1", RECENT);
    device.push(server.addr());
    device.write_item("i-erased", "s-erased", OLD);
    device.write_item("i-kept", "s1", OLD);
    // The attribute key of a persona record is text the caller chose.
    device.write_stable("a-key");
    let refused = PushSettlement {
        kind: "persona_stable",
        held: vec![("a-key".into(), None)],
        ..PushSettlement::default()
    };
    device.store.push_settle(BANK, &refused).expect("queue it");
    assert_eq!(device.queued(), 3);

    let salt = rand::random::<[u8; 32]>();
    device
        .store
        .erase_subject(&SubjectEraseSpec {
            bank_id: BANK,
            subject_id: "s-erased",
            request_id: "r-1",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-09-17T11:00:00Z",
            salt: &salt,
            slot: None,
            banks: None,
        })
        .expect("erase");
    assert_eq!(
        device.queued(),
        1,
        "the erasure empties the queue of its subject"
    );

    device.push(server.addr());
    let rows = served(&relay);
    assert!(rows.iter().any(|row| row.entity_id == "i-kept"));
    assert!(
        rows.iter().all(|row| row.entity_id != "i-erased"),
        "{rows:?}"
    );
    assert_eq!(device.queued(), 0);
    server.stop();
}

#[test]
fn sqlite_an_erased_record_is_not_sent() {
    on_sqlite(an_erased_record_is_not_sent);
}

#[test]
fn postgres_an_erased_record_is_not_sent() {
    on_postgres(an_erased_record_is_not_sent);
}

/// A push that stops after the server accepted leaves the record queued. The next one
/// sends it again, and the server answers that it has it.
fn an_accepted_record_that_is_still_queued_is_sent_once<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    device.write_item("i-1", "s1", RECENT);
    device.push(server.addr());
    let stopped = PushSettlement {
        kind: "item",
        held: vec![("i-1".into(), None)],
        ..PushSettlement::default()
    };
    device.store.push_settle(BANK, &stopped).expect("queue it");
    assert_eq!(device.queued(), 1);

    let status = device.push(server.addr());
    assert_eq!((served(&relay).len(), device.queued()), (1, 0));
    assert!(status.refused_rows.is_empty(), "{:?}", status.refused_rows);
    server.stop();
}

#[test]
fn sqlite_an_accepted_record_that_is_still_queued_is_sent_once() {
    on_sqlite(an_accepted_record_that_is_still_queued_is_sent_once);
}

#[test]
fn postgres_an_accepted_record_that_is_still_queued_is_sent_once() {
    on_postgres(an_accepted_record_that_is_still_queued_is_sent_once);
}

/// An open triple is not a change to send: it is not pending, and a close behind more
/// open triples than one feed page holds goes out with the next push.
fn open_triples_hold_back_no_close<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    for n in 0..=crate::PULL_PAGE_LIMIT {
        let name = format!("open-{n}");
        device.write_triple(&name, &name, OLD, None);
    }
    // Their carrier items are one more than a page.
    device.push(server.addr());
    let status = device.push(server.addr());
    assert_eq!((status.pending_push, device.queued()), (0, 0));

    device
        .writer
        .triple_end(BANK, "open-0", "uses", None, RECENT, RECENT)
        .expect("close");
    let status = device.push(server.addr());

    assert_eq!(served_at(&relay, "triple", RECENT), 1);
    assert_eq!((status.pending_push, device.queued()), (0, 0));
    server.stop();
}

#[test]
fn sqlite_open_triples_hold_back_no_close() {
    on_sqlite(open_triples_hold_back_no_close);
}

#[test]
fn postgres_open_triples_hold_back_no_close() {
    on_postgres(open_triples_hold_back_no_close);
}

/// Older records are written through one handle while the other pushes newer ones, so
/// the position moves between their writes.
fn writes_during_a_push_are_all_sent<S: Records>(device: &Device<S>) {
    const EACH: usize = 40;
    let (server, relay, _kms) = serve(&[BANK]);
    let writes = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for n in 0..EACH {
                device.write_item(&format!("i-old-{n}"), "s1", OLD);
                let recent = format!("2026-03-01T00:00:{n:02}Z");
                device.write_item(&format!("i-new-{n}"), "s1", &recent);
                writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        while writes.load(std::sync::atomic::Ordering::SeqCst) < EACH {
            device.push(server.addr());
        }
    });
    let status = device.push(server.addr());

    assert_eq!((status.pending_push, device.queued()), (0, 0));
    assert_eq!(served_at(&relay, "item", OLD), EACH, "older records");
    assert_eq!(served(&relay).len(), EACH * 2, "every record once");
    server.stop();
}

#[test]
fn sqlite_writes_during_a_push_are_all_sent() {
    on_sqlite(writes_during_a_push_are_all_sent);
}

#[test]
fn postgres_writes_during_a_push_are_all_sent() {
    on_postgres(writes_during_a_push_are_all_sent);
}
