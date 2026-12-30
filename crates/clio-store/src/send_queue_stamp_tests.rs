// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a later write of a record is told
//! from the one a push already read.
//!
//! ## Owns
//! - A write between the page read and the settlement, on both backends
//! - The change stamp of a second write in one second
//! - The form of the change stamp an invalidate writes
//!
//! ## Does not own
//! - The other queue rules (`send_queue_tests`)
//! - What a receiver does with the record (`clio-sync`)
//!
//! ## Boundary
//!
//! Tests here break when a change can count as sent although no push carried it.
//!
//! Keep this module focused on change stamps.

use super::{PushSettlement, later_stamp};
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{SlotStore, belief, on_sqlite, semantic};
use crate::test_unique::unique;
use crate::{AssocEdgeRecord, AssocKind, PersonaStore};
use clio_types::{PersonaPreference, PersonaStableEntry};

const STAMP: &str = "2026-03-01T00:00:00Z";
const START: &str = "1970-01-01T00:00:00Z\u{1f}";

/// Settle a push of `kind` that read the record `id` under `stamp`, and report whether
/// the next push still sends it.
fn still_sent(store: &impl SlotStore, bank: &str, kind: &str, stamp: &str, id: &str) -> bool {
    let end = format!("{stamp}\u{1f}{id}");
    let settlement = PushSettlement {
        kind,
        advance: Some((START.into(), end.clone())),
        page: vec![(id.into(), stamp.into())],
        ..PushSettlement::default()
    };
    store.push_settle(bank, &settlement).unwrap();
    let past = match kind {
        "assoc_edge" => store.feed_assoc(bank, &end, 10).unwrap().len(),
        _ => store.feed_beliefs(bank, &end, 10).unwrap().len(),
    };
    past > 0 || store.send_queue_count(bank).unwrap() > 0
}

fn an_edge_written_again_under_its_stamp_is_still_sent(store: &impl SlotStore) {
    let bank = unique("b-stamp-edge");
    for id in ["a", "b"] {
        let item = semantic(&bank, &bank, id);
        store.create_memory_item(&item, "agent").unwrap();
    }
    let mut edge = AssocEdgeRecord {
        id: format!("{bank}-edge"),
        bank_id: bank.clone(),
        source_id: format!("{bank}-a"),
        target_id: format!("{bank}-b"),
        assoc_kind: AssocKind::Explicit,
        relationship: Some("uses".into()),
        weight: 0.5,
        last_updated_at: STAMP.into(),
    };
    store.put_assoc_edge(&edge).unwrap();
    let read = store.feed_assoc(&bank, START, 10).unwrap();

    edge.weight = 0.9;
    store.put_assoc_edge(&edge).unwrap();

    let stamp = &read[0].transaction_time;
    assert!(still_sent(store, &bank, "assoc_edge", stamp, &edge.id));
}

fn a_corrected_belief_that_keeps_its_stamp_is_still_sent(store: &impl SlotStore) {
    let bank = unique("b-stamp-belief");
    let held = belief(&bank, &bank, "held");
    store.create_belief(&held, "agent").unwrap();
    store.sql(&format!(
        "UPDATE beliefs SET updated_at = '2099-01-01T00:00:00Z' WHERE id = '{}'",
        held.id
    ));
    let read = store.feed_beliefs(&bank, START, 10).unwrap();

    store.correct_context(&bank, &held.id, "corrected").unwrap();

    assert!(still_sent(store, &bank, "belief", &read[0].0, &held.id));
}

/// The whole second of a persona stamp, which is epoch milliseconds.
fn second(stamp: &str) -> i64 {
    stamp.parse::<i64>().expect("epoch millis") / 1_000
}

fn persona_writes_in_one_second_get_their_own_stamps(store: &(impl SlotStore + PersonaStore)) {
    let bank = unique("b-stamp-persona");
    let entry = PersonaStableEntry {
        bank_id: bank.clone(),
        key: "tone".into(),
        value: "plain".into(),
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: None,
        admission_score: 0.8,
        as_of: STAMP.into(),
        valid_until: None,
    };
    let pref = PersonaPreference {
        bank_id: bank.clone(),
        key: "brevity".into(),
        value: 0.2,
        trend: 0.2,
        confidence: None,
        source: "explicit".into(),
        source_ref: None,
        context: None,
        admission_score: 0.8,
        as_of: STAMP.into(),
    };
    let stable = || {
        store.feed_persona_stable(&bank, START, 10).unwrap()[0]
            .0
            .clone()
    };
    let preference = || {
        store.feed_persona_preferences(&bank, START, 10).unwrap()[0]
            .0
            .clone()
    };
    store.put_stable_entry(&entry, "agent").unwrap();
    store.put_preference_state(&pref, "agent").unwrap();
    let first = (second(&stable()), second(&preference()));

    store.put_stable_entry(&entry, "agent").unwrap();
    store.put_preference_state(&pref, "agent").unwrap();

    assert!(second(&stable()) > first.0, "stable entry");
    assert!(second(&preference()) > first.1, "preference");
}

fn an_invalidate_writes_its_stamp_as_other_writes_do(store: &impl SlotStore) {
    let bank = unique("b-stamp-invalid");
    let item = semantic(&bank, &bank, "item");
    store.create_memory_item(&item, "agent").unwrap();

    store
        .invalidate_item(&bank, &item.id, STAMP, STAMP, None, "agent")
        .unwrap();

    let stored = store.get_memory_item(&bank, &item.id).unwrap().unwrap();
    assert_eq!(
        crate::canonical_stamp(&stored.updated_at).as_ref(),
        Some(&stored.updated_at)
    );
}

#[test]
fn a_local_write_names_a_later_second_than_the_one_it_replaces() {
    let held = Some("2026-03-01T00:00:01Z");
    let next = "2026-03-01T00:00:02Z";
    assert_eq!(later_stamp(held, "2026-03-01T00:00:00Z"), next);
    assert_eq!(later_stamp(held, "2026-03-01T00:00:01.900Z"), next);
    assert_eq!(
        later_stamp(held, "2026-03-01T00:00:05Z"),
        "2026-03-01T00:00:05Z"
    );
    assert_eq!(later_stamp(held, "1772323200500"), "1772323202000");
    assert_eq!(later_stamp(held, "no stamp"), "no stamp");
    assert_eq!(later_stamp(None, "1772323200500"), "1772323200500");
    assert_eq!(later_stamp(Some("no stamp"), next), next);
}

#[test]
fn sqlite_an_edge_written_again_under_its_stamp_is_still_sent() {
    on_sqlite(|open| an_edge_written_again_under_its_stamp_is_still_sent(&open()));
}

#[test]
fn postgres_an_edge_written_again_under_its_stamp_is_still_sent() {
    on_postgres(|open| an_edge_written_again_under_its_stamp_is_still_sent(&open()));
}

#[test]
fn sqlite_a_corrected_belief_that_keeps_its_stamp_is_still_sent() {
    on_sqlite(|open| a_corrected_belief_that_keeps_its_stamp_is_still_sent(&open()));
}

#[test]
fn postgres_a_corrected_belief_that_keeps_its_stamp_is_still_sent() {
    on_postgres(|open| a_corrected_belief_that_keeps_its_stamp_is_still_sent(&open()));
}

#[test]
fn sqlite_persona_writes_in_one_second_get_their_own_stamps() {
    on_sqlite(|open| persona_writes_in_one_second_get_their_own_stamps(&open()));
}

#[test]
fn postgres_persona_writes_in_one_second_get_their_own_stamps() {
    on_postgres(|open| persona_writes_in_one_second_get_their_own_stamps(&open()));
}

#[test]
fn sqlite_an_invalidate_writes_its_stamp_as_other_writes_do() {
    on_sqlite(|open| an_invalidate_writes_its_stamp_as_other_writes_do(&open()));
}

#[test]
fn postgres_an_invalidate_writes_its_stamp_as_other_writes_do() {
    on_postgres(|open| an_invalidate_writes_its_stamp_as_other_writes_do(&open()));
}
