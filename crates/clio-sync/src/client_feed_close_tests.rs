// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a push dates a triple close by its
//! transaction time, whatever valid end the close names.
//!
//! ## Owns
//! - Closes that end later than now: sent once, not pending, in the way of no later close
//! - Such a close dated behind the push position
//!
//! ## Does not own
//! - The devices and records (`client_feed_queue_fixtures`)
//! - Records of the other kinds behind the position (`client_feed_queue_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a push leaves a close behind; they never change the push.
//!
//! Keep this module focused on triple closes.

use crate::client::client_tests::serve;
use crate::client_feed_queue_fixtures::{
    BANK, Device, OLD, RECENT, Records, on_postgres, on_sqlite, served_at,
};

/// A valid end later than any run of this test.
const LATER: &str = "2999-01-01T00:00:00Z";

fn closes_with_a_later_end_hold_back_nothing<S: Records>(device: &Device<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    let page = crate::PULL_PAGE_LIMIT;
    let end = |n: usize, at: &str| {
        let subject = format!("later-{n}");
        let closed = device
            .writer
            .triple_end(BANK, &subject, "uses", None, LATER, at);
        closed.expect("close");
    };
    for n in 0..=page + 1 {
        let name = format!("later-{n}");
        device.write_triple(&name, &name, OLD, None);
    }
    for n in 1..=page {
        end(n, "2026-02-01T00:00:00Z");
    }
    // The carrier items are more than a page.
    device.push(server.addr());
    device.push(server.addr());

    end(0, RECENT);
    let status = device.push(server.addr());
    assert_eq!(
        (
            served_at(&relay, "triple", RECENT),
            status.pending_push,
            device.queued()
        ),
        (1, 0, 0),
        "(the next close on the server, pending, queued)"
    );

    end(page + 1, "2026-02-15T00:00:00Z");
    let status = device.push(server.addr());
    assert_eq!(
        (
            served_at(&relay, "triple", "2026-02-15T00:00:00Z"),
            status.pending_push,
            device.queued()
        ),
        (1, 0, 0),
        "(the close dated behind the position, pending, queued)"
    );
    server.stop();
}

#[test]
fn sqlite_closes_with_a_later_end_hold_back_nothing() {
    on_sqlite(closes_with_a_later_end_hold_back_nothing);
}

#[test]
fn postgres_closes_with_a_later_end_hold_back_nothing() {
    on_postgres(closes_with_a_later_end_hold_back_nothing);
}
