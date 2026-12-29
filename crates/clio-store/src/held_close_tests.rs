// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the unit tests of what a peer's close ends and which
//! edges show that it is held.
//!
//! ## Owns
//! - Each kind of evidence, and the ends that are none
//! - The end and record time a copy takes from its first close
//!
//! ## Does not own
//! - Closes that travel between nodes (`clio-sync`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{HeldClose, StoredEdge, peer_end};
use clio_types::{CloseOrigin, PeerClose, TimeAxis, TripleQuery};

const RECORDED: &str = "2024-02-01T00:00:00Z";
const COPIED: &str = "2024-02-02T00:00:00Z";
const STATED: &str = "2024-01-15T00:00:00Z";
const OTHER: &str = "2024-03-01T00:00:00Z";
const TO_COME: &str = "2999-01-01T00:00:00Z";

fn fact() -> TripleQuery {
    TripleQuery {
        bank_id: "b".into(),
        subject: None,
        predicate: None,
        object: None,
        as_of: None,
        time_axis: TimeAxis::Valid,
    }
}

fn first(at: &str, stated: Option<&str>) -> CloseOrigin {
    CloseOrigin {
        mutation: "m1".into(),
        edge: "e1".into(),
        at: at.into(),
        stated: stated.map(str::to_owned),
    }
}

/// The close `m2` of the edge `e2`.
fn close<'a>(
    fact: &'a TripleQuery,
    at: &'a str,
    stated: Option<&'a str>,
    copy_of: Option<&'a CloseOrigin>,
) -> PeerClose<'a> {
    PeerClose {
        fact,
        mutation: "m2",
        edge: "e2",
        at,
        stated,
        copy_of,
    }
}

fn edge<'a>(
    id: &'a str,
    valid_until: Option<&'a str>,
    tx_until: Option<&'a str>,
    ended_by: Option<&'a str>,
) -> StoredEdge<'a> {
    StoredEdge {
        id,
        tx_from: "2024-01-01T00:00:00Z",
        valid_until,
        tx_until,
        ended_by,
    }
}

#[test]
fn an_edge_shows_a_close_by_its_id_its_edge_or_its_record_time() {
    let (fact, first) = (fact(), first(RECORDED, Some(STATED)));
    let held = HeldClose::of(&close(&fact, COPIED, None, Some(&first)));
    let ended = Some(OTHER);
    for (stored, shown) in [
        (edge("e2", None, ended, None), true),
        (edge("e1", None, ended, None), true),
        (edge("e1", None, None, None), false),
        (edge("e3", None, Some(COPIED), None), true),
        (edge("e3", None, Some(RECORDED), None), true),
        (edge("e3", ended, ended, Some("m1")), true),
        (edge("e3", ended, ended, Some("m2")), false),
        (edge("e3", ended, ended, None), false),
        // Two closes can state one end.
        (edge("e3", Some(STATED), ended, None), false),
        (edge("e3", Some(STATED), None, None), false),
        (edge("e3", Some(RECORDED), ended, None), false),
    ] {
        let named = format!(
            "{} {:?} {:?}",
            stored.id, stored.valid_until, stored.tx_until
        );
        assert_eq!(
            held.is_shown_by(&stored),
            shown,
            "{named} {:?}",
            stored.ended_by
        );
    }
}

/// An edge recorded after the close it took ends one second after its start.
#[test]
fn a_moved_record_time_shows_a_close_only_where_no_id_does() {
    let fact = fact();
    let held = HeldClose::of(&close(&fact, RECORDED, None, None));
    let moved = |ended_by| StoredEdge {
        tx_from: OTHER,
        ..edge("e3", Some(RECORDED), Some("2024-03-01T00:00:01Z"), ended_by)
    };
    assert!(held.is_shown_by(&moved(None)));
    assert!(!held.is_shown_by(&moved(Some("m9"))));
}

/// An edge with a stated end and no close travels at that end.
#[test]
fn a_stated_end_a_close_travels_at_shows_only_the_edge_it_names() {
    let fact = fact();
    for (at, stated) in [(STATED, Some(STATED)), (TO_COME, None)] {
        let held = HeldClose::of(&close(&fact, at, stated, None));
        assert!(!held.is_shown_by(&edge("e3", Some(at), Some(at), Some("m9"))));
        assert!(held.is_shown_by(&edge("e2", Some(at), None, None)));
    }
}

#[test]
fn a_copy_takes_the_end_and_the_record_time_of_its_first_close() {
    let fact = fact();
    let pair = |end: &str, recorded: &str| (end.to_owned(), recorded.to_owned());
    let stated = first(RECORDED, Some(STATED));
    let copy = close(&fact, COPIED, Some(OTHER), Some(&stated));
    assert_eq!(peer_end(&copy), pair(STATED, RECORDED));
    let plain = first(RECORDED, None);
    let copy = close(&fact, COPIED, Some(OTHER), Some(&plain));
    assert_eq!(peer_end(&copy), pair(RECORDED, RECORDED));
    // The first close cannot be recorded after its copy.
    for at in ["soon", OTHER] {
        let odd = first(at, Some("later"));
        let copy = close(&fact, COPIED, None, Some(&odd));
        assert_eq!(peer_end(&copy), pair(COPIED, COPIED), "{at}");
    }
    let own = close(&fact, RECORDED, Some(STATED), None);
    assert_eq!(peer_end(&own), pair(STATED, RECORDED));
}
