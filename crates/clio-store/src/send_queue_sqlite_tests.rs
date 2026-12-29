// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for running the send queue rules on SQLite.
//!
//! ## Owns
//! - The SQLite registrations of the shared scenarios
//! - The kinds the queue does not take
//!
//! ## Does not own
//! - The scenarios (`send_queue_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the SQLite bodies break a queue rule; they never change
//! them.
//!
//! Keep this module focused on the SQLite registrations.

use crate::send_queue::send_queue_tests as rules;
use crate::send_queue::{PushSettlement, SendQueueStore};
use crate::subject_slot::subject_slot_fixtures::on_sqlite;

#[test]
fn a_write_the_feed_passed_is_queued() {
    on_sqlite(|open| rules::a_write_the_feed_passed_is_queued(&open()));
}

#[test]
fn a_move_queues_what_it_passes_unsent() {
    on_sqlite(|open| rules::a_move_queues_what_it_passes_unsent(&open()));
}

#[test]
fn an_answer_to_an_earlier_send_keeps_a_later_change() {
    on_sqlite(|open| rules::an_answer_to_an_earlier_send_keeps_a_later_change(&open()));
}

#[test]
fn held_records_go_last() {
    on_sqlite(|open| rules::held_records_go_last(&open()));
}

#[test]
fn an_erased_subject_is_not_queued() {
    on_sqlite(|open| rules::an_erased_subject_is_not_queued(&open()));
}

#[test]
fn a_database_without_the_table_gets_it_on_open() {
    on_sqlite(|open| rules::a_database_without_the_table_gets_it_on_open(open));
}

#[test]
fn a_kind_without_a_feed_settles_nothing() {
    on_sqlite(|open| {
        let store = open();
        let settlement = PushSettlement {
            kind: "unknown",
            held: vec![("r-1".into(), None)],
            ..PushSettlement::default()
        };
        store.push_settle("b", &settlement).unwrap();
        store
            .with_conn(|conn| {
                let tx = conn.transaction().unwrap();
                super::queue_unmoved(&tx, "b", "unknown", "r-1", "agent")
            })
            .unwrap();
        assert_eq!(store.send_queue_count("b").unwrap(), 0);
    });
}
