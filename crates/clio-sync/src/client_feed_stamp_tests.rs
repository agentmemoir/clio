// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the rule that a second write of a record in one
//! second reaches the receiver.
//!
//! ## Owns
//! - Two content updates of an item, an edge and a belief inside one second
//!
//! ## Does not own
//! - The stamp a store gives a write (`clio-store`)
//! - The devices and records (`client_feed_queue_fixtures`)
//!
//! ## Boundary
//!
//! Tests here break when the receiver takes a later write for the one it has.
//!
//! Keep this module focused on writes inside one second.

use crate::apply_fixtures::edge;
use crate::client::client_tests::sqlite;
use crate::client_feed_queue_fixtures::{
    BANK, Device, RECENT, Records, on_postgres_pair, on_sqlite, serve_keyed,
};
use clio_types::{ConfidenceEntry, SourceType};
use std::sync::Arc;

fn a_second_update_of_an_item_arrives<S: Records>(sender: &Device<S>, receiver: &Arc<S>) {
    let server = serve_keyed(receiver);
    sender.write_item("i-1", "s1", RECENT);
    sender.push(server.addr());
    let read = sender.writer.get_memory_item(BANK, "i-1").expect("read");
    let mut item = read.expect("item");

    for source in ["one", "two"] {
        item.source_ref = Some(source.into());
        item.updated_at = RECENT.into();
        sender
            .writer
            .update_memory_item(&item, "agent")
            .expect("update");
        sender.push(server.addr());
    }

    let taken = receiver.get_memory_item(BANK, "i-1").expect("read");
    assert_eq!(taken.expect("item").source_ref.as_deref(), Some("two"));
    server.stop();
}

fn a_second_write_of_an_edge_arrives<S: Records>(sender: &Device<S>, receiver: &Arc<S>) {
    let server = serve_keyed(receiver);
    sender.write_item("i-a", "s1", RECENT);
    sender.write_item("i-b", "s1", RECENT);
    let mut link = edge(BANK, "e-1", "i-a", "i-b", RECENT);
    link.weight = 0.25;
    sender.writer.put_assoc_edge(&link).expect("edge");
    sender.push(server.addr());

    link.weight = 0.75;
    sender.writer.put_assoc_edge(&link).expect("edge");
    sender.push(server.addr());

    let taken = receiver.get_assoc_edge(BANK, "e-1").expect("read");
    assert!((taken.expect("edge").weight - 0.75).abs() < f64::EPSILON);
    server.stop();
}

fn a_second_entry_of_a_belief_arrives<S: Records>(sender: &Device<S>, receiver: &Arc<S>) {
    let server = serve_keyed(receiver);
    sender.write_belief("b-1", "2026-03-01T00:00:00.100Z");
    sender.push(server.addr());

    let at = "2026-03-01T00:00:00.900Z";
    let entry = ConfidenceEntry::new(at, 0.4, "ev-2", SourceType::UserStated).expect("entry");
    sender
        .writer
        .append_confidence(BANK, "b-1", &entry, "agent")
        .expect("append");
    sender.push(server.addr());

    let taken = receiver.get_belief(BANK, "b-1").expect("read");
    assert_eq!(taken.expect("belief").confidence_history.len(), 2);
    server.stop();
}

#[test]
fn sqlite_a_second_update_of_an_item_arrives() {
    on_sqlite(|sender| a_second_update_of_an_item_arrives(sender, &sqlite()));
}

#[test]
fn postgres_a_second_update_of_an_item_arrives() {
    on_postgres_pair(|sender, receiver| {
        a_second_update_of_an_item_arrives(sender, &receiver.store);
    });
}

#[test]
fn sqlite_a_second_write_of_an_edge_arrives() {
    on_sqlite(|sender| a_second_write_of_an_edge_arrives(sender, &sqlite()));
}

#[test]
fn postgres_a_second_write_of_an_edge_arrives() {
    on_postgres_pair(|sender, receiver| {
        a_second_write_of_an_edge_arrives(sender, &receiver.store);
    });
}

#[test]
fn sqlite_a_second_entry_of_a_belief_arrives() {
    on_sqlite(|sender| a_second_entry_of_a_belief_arrives(sender, &sqlite()));
}

#[test]
fn postgres_a_second_entry_of_a_belief_arrives() {
    on_postgres_pair(|sender, receiver| {
        a_second_entry_of_a_belief_arrives(sender, &receiver.store);
    });
}
