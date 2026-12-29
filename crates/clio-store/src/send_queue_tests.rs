// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rules of the send queue that hold on both
//! backends: which write queues its record, and what one settlement does.
//!
//! ## Owns
//! - The scenarios each backend runs (`send_queue_sqlite_tests`,
//!   `send_queue_postgres_tests`)
//! - The reading of a stored position
//!
//! ## Does not own
//! - What a push sends (`clio-sync`)
//! - The lock that orders a write and a settlement on Postgres
//!   (`send_queue_postgres_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a record can leave the queue unsent; they never change
//! the queue.
//!
//! Keep this module focused on the queue rules.

use super::{FEED_END, PushSettlement, QueuedSend, position_labels, stored_position, unsent};
use crate::push_watermark::encode_watermark;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, semantic, shred_shared_key};
use crate::test_unique::unique;

const POSITION: &str = "2026-03-01T00:00:00Z";
const BEFORE: &str = "2026-01-01T00:00:00Z";
const AFTER: &str = "2026-04-01T00:00:00Z";
/// No queued record.
const NONE: [String; 0] = [];
const START: &str = "1970-01-01T00:00:00Z\u{1f}";

/// Write item `id` with every time at `stamp`, and return its row id.
fn write(store: &impl SlotStore, bank: &str, id: &str, stamp: &str) -> String {
    let mut item = semantic(bank, bank, id);
    for time in [
        &mut item.valid_from,
        &mut item.tx_from,
        &mut item.created_at,
        &mut item.updated_at,
    ] {
        stamp.clone_into(time);
    }
    store.create_memory_item(&item, "agent").unwrap();
    item.id
}

fn queued(store: &impl SlotStore, bank: &str) -> Vec<String> {
    let page = store.send_queue_page(bank, 100).unwrap();
    assert_eq!(
        store.send_queue_count(bank).unwrap(),
        i64::try_from(page.len()).unwrap()
    );
    page.into_iter().map(|row| row.record_id).collect()
}

/// The mark the feed reads with row `id` now, which is what a push that sends it holds.
fn mark(store: &impl SlotStore, bank: &str, id: &str) -> String {
    let feed = store.feed_items(bank, START, 100).unwrap();
    let row = feed.into_iter().find(|row| row.entity_id == id);
    row.expect("the feed returns the row").change_mark
}

/// Move the item position of `bank` from the start to `to`, with `page` sent: each
/// entry is an id and the mark it was sent with.
fn move_to(store: &impl SlotStore, bank: &str, to: (&str, &str), page: &[(&str, &str)]) {
    let owned = |(id, mark): &(&str, &str)| ((*id).to_owned(), (*mark).to_owned());
    let settlement = PushSettlement {
        kind: "item",
        advance: Some((START.to_owned(), format!("{}\u{1f}{}", to.0, to.1))),
        page: page.iter().map(owned).collect(),
        ..PushSettlement::default()
    };
    store.push_settle(bank, &settlement).unwrap();
}

/// A write queues its record exactly when the feed no longer returns it.
pub(crate) fn a_write_the_feed_passed_is_queued(store: &impl SlotStore) {
    let bank = unique("b-queue");
    write(store, &bank, "first", BEFORE);
    assert!(queued(store, &bank).is_empty(), "no push has run");
    // The position keeps the id of a stored row only.
    let middle = write(store, &bank, "m", POSITION);
    let first = format!("{bank}-first");
    move_to(
        store,
        &bank,
        (POSITION, &middle),
        &[
            (&first, &mark(store, &bank, &first)),
            (&middle, &mark(store, &bank, &middle)),
        ],
    );

    let passed = [
        write(store, &bank, "a", POSITION),
        write(store, &bank, "old", BEFORE),
    ];
    let later = [
        write(store, &bank, "z", POSITION),
        write(store, &bank, "new", AFTER),
    ];

    let mut found = queued(store, &bank);
    found.sort_unstable();
    assert_eq!(found, passed);
    let feed = store
        .feed_items(&bank, &format!("{POSITION}\u{1f}{middle}"), 10)
        .unwrap();
    let ids: Vec<_> = feed.into_iter().map(|row| row.entity_id).collect();
    assert_eq!(ids, later);
}

/// A write that commits between the read of a page and its settlement is queued by the
/// move, and so is a record of the page that changed in between.
pub(crate) fn a_move_queues_what_it_passes_unsent(store: &impl SlotStore) {
    let bank = unique("b-move");
    let sent = write(store, &bank, "sent", POSITION);
    let changed = write(store, &bank, "changed", BEFORE);
    let written = write(store, &bank, "written", BEFORE);
    let later = write(store, &bank, "later", AFTER);
    move_to(
        store,
        &bank,
        (POSITION, &sent),
        &[
            (&sent, &mark(store, &bank, &sent)),
            (&changed, "the mark of an earlier version"),
        ],
    );
    let mut found = queued(store, &bank);
    found.sort_unstable();
    assert_eq!(found, [changed, written], "not {sent}, not {later}");
}

/// An answer removes or holds the record only as it was sent.
pub(crate) fn an_answer_to_an_earlier_send_keeps_a_later_change(store: &impl SlotStore) {
    let bank = unique("b-ticket");
    move_to(store, &bank, (POSITION, ""), &[]);
    let id = write(store, &bank, "item", BEFORE);
    let earlier = store.send_queue_page(&bank, 1).unwrap().remove(0);
    // The record changes again while its first version is on the way.
    store.sql(&format!(
        "UPDATE sync_send_queue SET ticket = 'later' WHERE bank_id = '{bank}'"
    ));
    let settle = |done: Vec<QueuedSend>, held| {
        let settlement = PushSettlement {
            kind: "item",
            done,
            held,
            ..PushSettlement::default()
        };
        store.push_settle(&bank, &settlement).unwrap();
    };
    settle(vec![earlier.clone()], Vec::new());
    assert_eq!(queued(store, &bank), [id.as_str()]);

    let held = "SELECT entity_id FROM sync_send_queue WHERE bank_id = $1 AND held_at IS NOT NULL";
    settle(Vec::new(), vec![(id.clone(), Some(earlier.ticket))]);
    assert!(
        store.strings(held, &bank).is_empty(),
        "the later change goes first"
    );
    settle(Vec::new(), vec![(id.clone(), Some("later".into()))]);
    assert_eq!(store.strings(held, &bank), [id.as_str()]);

    let now = store.send_queue_page(&bank, 1).unwrap();
    settle(now, Vec::new());
    assert_eq!(queued(store, &bank), NONE);
}

/// Records a push held go after the others, and one that is gone is not kept.
pub(crate) fn held_records_go_last(store: &impl SlotStore) {
    let bank = unique("b-held");
    let refused = write(store, &bank, "a-refused", BEFORE);
    let settlement = PushSettlement {
        kind: "item",
        held: vec![(refused.clone(), None), (format!("{bank}-gone"), None)],
        ..PushSettlement::default()
    };
    store.push_settle(&bank, &settlement).unwrap();
    let as_sent = mark(store, &bank, &refused);
    move_to(store, &bank, (POSITION, ""), &[(&refused, &as_sent)]);
    let next = write(store, &bank, "b-next", BEFORE);
    assert_eq!(queued(store, &bank), [next, refused]);
}

/// A subject marked erased has no record in the queue, whichever write comes.
pub(crate) fn an_erased_subject_is_not_queued(store: &impl SlotStore) {
    let bank = unique("b-erased");
    let id = write(store, &bank, "item", BEFORE);
    shred_shared_key(store, &bank);
    store.sql(&format!(
        "UPDATE subject_bank_keys SET shredded_at = 't1' WHERE bank_id = '{bank}'"
    ));
    move_to(store, &bank, (POSITION, ""), &[]);
    let settlement = PushSettlement {
        kind: "item",
        held: vec![(id, None)],
        ..PushSettlement::default()
    };
    store.push_settle(&bank, &settlement).unwrap();
    assert_eq!(queued(store, &bank), NONE);
}

/// A database of a release without the table gets it on open and keeps its position,
/// so an older write after the upgrade is queued.
pub(crate) fn a_database_without_the_table_gets_it_on_open<S: SlotStore>(open: &dyn Fn() -> S) {
    let bank = unique("b-upgrade");
    let before = open();
    let sent = write(&before, &bank, "sent", BEFORE);
    let as_sent = mark(&before, &bank, &sent);
    move_to(&before, &bank, (POSITION, ""), &[(&sent, &as_sent)]);
    before.sql("DROP TABLE sync_send_queue");
    drop(before);

    let after = open();
    assert_eq!(queued(&after, &bank), NONE);
    let older = write(&after, &bank, "older", BEFORE);
    assert_eq!(queued(&after, &bank), [older]);
    assert_eq!(
        after.feed_items(&bank, "", 10).unwrap().len(),
        2,
        "no record is lost"
    );
}

#[test]
fn a_write_compares_with_the_cursor_of_its_kind() {
    let [own, shared] = position_labels("item");
    let read = |cursors: &[(&String, String)]| {
        let cursors: Vec<_> = cursors
            .iter()
            .map(|(label, token)| ((*label).clone(), token.clone()))
            .collect();
        stored_position("b", "item", &cursors)
    };
    let token = |stamp: &str| encode_watermark("b", &format!("{stamp}\u{1f}i-1"));
    let end = Some((FEED_END.to_owned(), String::new()));

    assert_eq!(read(&[]), None, "no push has run");
    let both = [(&shared, token(BEFORE)), (&own, token(POSITION))];
    assert_eq!(read(&both), Some((POSITION.into(), "i-1".into())));
    assert_eq!(read(&[(&shared, token(BEFORE))]), end, "not converted yet");
    assert_eq!(read(&[(&own, "damaged".into())]), end);
}

#[test]
fn a_record_is_sent_only_with_the_stamp_the_page_held() {
    let row = |id: &str, stamp: &str| (id.to_owned(), stamp.to_owned());
    let settlement = PushSettlement {
        page: vec![row("sent", "t1"), row("changed", "t1")],
        ..PushSettlement::default()
    };
    let passed = vec![row("sent", "t1"), row("changed", "t2"), row("new", "t1")];
    assert_eq!(unsent(passed, &settlement), ["changed", "new"]);
}

#[test]
fn a_kind_without_a_feed_is_not_queued() {
    assert!(super::feed_kind("unknown").is_none());
}
