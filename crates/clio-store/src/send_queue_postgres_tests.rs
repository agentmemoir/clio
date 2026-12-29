// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the send queue rules on Postgres, and
//! for the lock that orders a write and a settlement there.
//!
//! ## Owns
//! - The Postgres registrations of the shared scenarios
//! - The order of a write that has not committed and a settlement
//!
//! ## Does not own
//! - The scenarios (`send_queue_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the Postgres bodies break a queue rule; they never change
//! them.
//!
//! Keep this module focused on the Postgres registrations and the lock.

use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::send_queue::send_queue_tests as rules;
use crate::send_queue::{PushSettlement, SendQueueStore};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::semantic;
use crate::test_unique::unique;
use std::time::Duration;

#[test]
fn a_write_the_feed_passed_is_queued() {
    on_postgres(|open| rules::a_write_the_feed_passed_is_queued(&open()));
}

#[test]
fn a_move_queues_what_it_passes_unsent() {
    on_postgres(|open| rules::a_move_queues_what_it_passes_unsent(&open()));
}

#[test]
fn an_answer_to_an_earlier_send_keeps_a_later_change() {
    on_postgres(|open| rules::an_answer_to_an_earlier_send_keeps_a_later_change(&open()));
}

#[test]
fn held_records_go_last() {
    on_postgres(|open| rules::held_records_go_last(&open()));
}

#[test]
fn an_erased_subject_is_not_queued() {
    on_postgres(|open| rules::an_erased_subject_is_not_queued(&open()));
}

#[test]
fn a_database_without_the_table_gets_it_on_open() {
    on_postgres(|open| rules::a_database_without_the_table_gets_it_on_open(open));
}

/// The write read the position before the settlement moves it, so it queues nothing. The
/// settlement has to wait for it, or neither of the two sees the other.
#[test]
fn a_settlement_waits_for_a_write_that_read_the_position() {
    on_postgres(|open| {
        let (writer, pusher) = (open(), open());
        let bank = unique("b-lock");
        let mut item = semantic(&bank, &bank, "item");
        item.updated_at = "2026-04-01T00:00:00Z".into();
        writer.create_memory_item(&item, "agent").unwrap();
        let settlement = PushSettlement {
            kind: "item",
            advance: Some((
                "1970-01-01T00:00:00Z\u{1f}".into(),
                "2026-03-01T00:00:00Z\u{1f}".into(),
            )),
            ..PushSettlement::default()
        };
        std::thread::scope(|scope| {
            writer
                .with_client(|client| {
                    let mut tx = client.transaction().unwrap();
                    tx.execute(
                        "UPDATE items SET updated_at = '2026-01-01T00:00:00Z',
                           created_at = '2026-01-01T00:00:00Z',
                           tx_from = '2026-01-01T00:00:00Z' WHERE id = $1",
                        &[&item.id],
                    )
                    .unwrap();
                    super::queue_if_passed(&mut tx, &bank, "item", &item.id, "agent")?;
                    let settled = scope.spawn(|| pusher.push_settle(&bank, &settlement));
                    std::thread::sleep(Duration::from_millis(300));
                    assert!(!settled.is_finished(), "the settlement waits");
                    tx.commit().unwrap();
                    settled.join().unwrap()
                })
                .unwrap();
        });
        let queued = pusher.send_queue_page(&bank, 10).unwrap();
        assert_eq!(queued.len(), 1, "the move saw the write");
        assert_eq!(queued[0].record_id, item.id);
    });
}
