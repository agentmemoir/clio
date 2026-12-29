// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the read of one feed page and of one queued record.
//!
//! ## Owns
//! - One record of each kind read by its id
//! - The rows a page holds and passes over
//!
//! ## Does not own
//! - What a push does with the rows (`client_feed_queue_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a feed row is read or judged another way; they never change
//! the read.
//!
//! Keep this module focused on one feed page.

use super::{Packed, feed_page};
use crate::client_feed_queue_fixtures::{BANK, RECENT, on_sqlite};
use clio_store::one_record_body;

/// The feed id of each record `write_every_kind` writes.
const RECORDS: [(&str, &str); 8] = [
    ("item", "one-item"),
    ("assoc_edge", "one-edge"),
    ("triple", "one-triple"),
    ("persona_stable", "one-stable"),
    ("persona_preference", "one-preference"),
    ("belief", "one-belief"),
    ("task", "one-task-row"),
    ("failure", "one-failure"),
];

#[test]
fn a_queued_record_of_every_kind_is_read_alone() {
    on_sqlite(|device| {
        device.write_every_kind("one", RECENT);
        device.write_every_kind("two", RECENT);
        let config = device.config("127.0.0.1:1");
        for (kind, id) in RECORDS {
            let read = |id: &str| {
                feed_page(&config, BANK, kind, &one_record_body(id), 10, |_| true).expect("read")
            };
            let rows = read(id);
            assert_eq!(rows.len(), 1, "{kind}");
            assert_eq!(rows[0].id, id);
            assert!(matches!(rows[0].packed, Packed::Send(_)), "{kind}");
            assert!(read("not-stored").is_empty(), "{kind}");
        }
    });
}

#[test]
fn an_unknown_kind_has_no_rows() {
    on_sqlite(|device| {
        let config = device.config("127.0.0.1:1");
        let rows = feed_page(&config, BANK, "unknown", "", 10, |_| false).expect("read");
        assert!(rows.is_empty());
    });
}
