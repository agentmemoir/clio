// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a record this device cannot open
//! is contained to its row, on SQLite and PostgreSQL.
//!
//! ## Owns
//! - The push that holds such a row and sends the others, history rows included
//! - The status and pull that succeed beside it
//! - The received record that becomes a dead letter because of it
//!
//! ## Does not own
//! - The opener of sealed content (`clio-store`)
//! - An item this device cannot open (`client_feed_queue_tests`)
//!
//! ## Boundary
//!
//! A case about a persona or belief row the key store cannot open goes here.

use crate::client::client_tests::{paired_cfg, serve, sqlite};
use crate::client::{SyncClientConfig, ack_skip, pull, sync_status};
use crate::client_feed_package_fixtures::preference;
use crate::client_feed_queue_fixtures::{BANK, Device, OLD, RECENT, Records, serve_keyed, served};
use crate::credential_fixtures::unique_name;
use clio_store::{
    DeadLetterStatus, LocalDevKms, PersonaStore, PostgresStore, ScopedSchema, SqliteStore,
};
use clio_types::PersonaPreference;
use std::sync::Arc;

/// A device, and a second handle on its database whose key store is another one, so
/// the device does not open what that handle seals.
struct Split<S> {
    own: Device<S>,
    foreign: Device<S>,
}

fn split<S>(open: impl Fn() -> Arc<S>) -> Split<S> {
    let device = || {
        let store = open();
        Device {
            writer: Arc::clone(&store),
            store,
        }
    };
    Split {
        own: device(),
        foreign: device(),
    }
}

fn on_sqlite(scenario: impl FnOnce(&Split<SqliteStore>)) {
    let path = std::env::temp_dir().join(format!("{}.db", unique_name("clio-unopened")));
    scenario(&split(|| {
        let kms = Arc::new(LocalDevKms::new());
        Arc::new(SqliteStore::open(&path, kms).expect("sqlite"))
    }));
    let _ = std::fs::remove_file(&path);
}

fn on_postgres(scenario: impl FnOnce(&Split<PostgresStore>)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    scenario(&split(|| {
        let kms = Arc::new(LocalDevKms::new());
        Arc::new(PostgresStore::open(schema.url(), kms).expect("postgres"))
    }));
}

fn write_preference<S: Records>(device: &Device<S>, key: &str) {
    let state = PersonaPreference {
        bank_id: BANK.into(),
        context: Some("why".into()),
        ..preference(key)
    };
    device
        .writer
        .put_preference_state(&state, "agent")
        .expect("preference");
}

fn write_context<S: Records>(device: &Device<S>, belief: &str, context: &str) {
    device
        .writer
        .belief_merge_context(BANK, belief, context, None, "agent")
        .expect("context");
}

/// One record of each kind that the device opens, and four that it does not: a
/// preference context, a belief context, a belief proposition and a persona value.
fn write_open_and_shut<S: Records>(split: &Split<S>) {
    let Split { own, foreign } = split;
    write_preference(own, "pref-open");
    own.write_stable("stable-open");
    own.write_belief("belief-open", RECENT);
    write_preference(foreign, "pref-shut");
    foreign.write_stable("stable-shut");
    foreign.write_belief("belief-shut", RECENT);
    own.write_belief("belief-shut-context", RECENT);
    write_context(foreign, "belief-shut-context", "why");
}

fn a_push_holds_what_it_cannot_open<S: Records>(split: &Split<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    write_open_and_shut(split);

    for _ in 0..2 {
        let status = split.own.push(server.addr());
        assert_eq!((status.pending_push, split.own.queued()), (4, 4));
        assert!(status.refused_rows.is_empty(), "{:?}", status.refused_rows);

        let rows = served(&relay);
        let mut kinds: Vec<&str> = rows.iter().map(|r| r.entity_kind.as_str()).collect();
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            ["belief", "persona", "persona"],
            "each open one, once"
        );
        assert!(rows.iter().any(|r| r.entity_id == "belief-open"));
    }
    server.stop();
}

fn status_and_pull_pass_over_what_cannot_open<S: Records>(split: &Split<S>) {
    let (server, _relay, _kms) = serve(&[BANK]);
    write_open_and_shut(split);
    let cfg = split.own.config(server.addr());
    let banks = [BANK.to_owned()];

    let status = sync_status(&cfg, &banks).expect("status");
    assert_eq!(status.banks[0].pending_push, 7);
    let pulled = pull(&cfg, &banks).expect("pull");
    assert_eq!(pulled[0].pending_push, 7);
    server.stop();
}

/// A peer that holds the same belief and persona key with other text, and one more
/// record.
fn peer(addr: &str) -> (Device<SqliteStore>, SyncClientConfig) {
    let store = sqlite();
    let peer = Device {
        writer: Arc::clone(&store),
        store: Arc::clone(&store),
    };
    peer.write_belief("belief-held", RECENT);
    write_context(&peer, "belief-held", "from the peer");
    peer.write_stable("stable-held");
    write_preference(&peer, "pref-other");
    let cfg = paired_cfg("dev-peer", &store, addr);
    (peer, cfg)
}

fn write_held<S: Records>(split: &Split<S>) {
    split.own.write_belief("belief-held", RECENT);
    write_context(&split.foreign, "belief-held", "held");
    split.foreign.write_stable("stable-held");
}

/// The record that met no held one applied, and the device still cannot open the
/// context of the held belief, so it was not replaced.
fn assert_held_stays_and_the_rest_applies<S: Records>(split: &Split<S>) {
    let other = split.own.store.get_preference(BANK, "pref-other");
    assert!(other.expect("read").is_some(), "the other record applies");
    let feed = split.own.store.feed_beliefs(BANK, "", 10).expect("feed");
    assert_eq!(feed[0].1.as_ref().unwrap_err(), "belief-held");
}

fn a_pushed_record_that_meets_a_shut_one_is_a_dead_letter<S: Records>(split: &Split<S>) {
    write_held(split);
    let server = serve_keyed(&split.own.store);
    let (_peer, cfg) = peer(server.addr());

    crate::client::push(&cfg, &[BANK.to_owned()]).expect("push");

    let open = split
        .own
        .store
        .dead_letter_list(BANK, DeadLetterStatus::Open, 10)
        .expect("dead letters");
    let reasons: Vec<&str> = open.iter().map(|row| row.reason_code.as_str()).collect();
    // The belief and the stable entry.
    assert_eq!(reasons, ["held_row_unopenable"; 2]);
    assert_held_stays_and_the_rest_applies(split);
    server.stop();
}

fn a_pulled_record_that_meets_a_shut_one_is_a_dead_letter<S: Records>(split: &Split<S>) {
    write_held(split);
    let (server, _relay, _kms) = serve(&[BANK]);
    let (_peer, cfg) = peer(server.addr());
    let banks = [BANK.to_owned()];
    crate::client::push(&cfg, &banks).expect("push");
    let receiver = SyncClientConfig {
        device_id: "dev-b".into(),
        ..split.own.config(server.addr())
    };

    // A pull stops at a dead letter and goes on once it is acknowledged.
    for kind in ["persona", "belief"] {
        let status = pull(&receiver, &banks).expect(kind);
        assert_eq!(status[0].dead_letter_open, 1, "{kind}");
        let open = split
            .own
            .store
            .dead_letter_list(BANK, DeadLetterStatus::Open, 1)
            .expect("dead letters");
        let listed: serde_json::Value = serde_json::from_str(&open[0].envelope_json).expect("json");
        assert_eq!(listed["entity_kind"], kind);
        assert_eq!(open[0].reason_code, "held_row_unopenable");
        ack_skip(&receiver, BANK, &open[0].sync_mutation_id, RECENT).expect("ack");
    }

    pull(&receiver, &banks).expect("pull");
    assert_held_stays_and_the_rest_applies(split);
    server.stop();
}

/// A task, a failure and a fact each with its carrier item, one set the device
/// opens and one it does not.
fn a_push_holds_a_history_row_it_cannot_open<S: Records>(split: &Split<S>) {
    let (server, relay, _kms) = serve(&[BANK]);
    let Split { own, foreign } = split;
    for (device, tag) in [(own, "open"), (foreign, "shut")] {
        device.write_task(&format!("task-{tag}"), RECENT);
        device.write_failure(&format!("failure-{tag}"), RECENT);
        let fact = format!("fact-{tag}");
        device.write_triple(&fact, &fact, OLD, Some(RECENT));
    }

    let status = own.push(server.addr());
    // The fact's carrier item, its close, the task and the failure. The carrier of
    // a task or a failure travels with that row.
    assert_eq!((status.pending_push, own.queued()), (4, 4));
    assert!(status.refused_rows.is_empty(), "{:?}", status.refused_rows);
    let sent: Vec<String> = served(&relay).into_iter().map(|r| r.entity_kind).collect();
    for kind in ["task", "failure", "triple"] {
        assert_eq!(sent.iter().filter(|k| *k == kind).count(), 1, "{sent:?}");
    }

    let banks = [BANK.to_owned()];
    let cfg = own.config(server.addr());
    sync_status(&cfg, &banks).expect("status");
    pull(&cfg, &banks).expect("pull");
    server.stop();
}

#[test]
fn sqlite_a_push_holds_a_history_row_it_cannot_open() {
    on_sqlite(a_push_holds_a_history_row_it_cannot_open);
}

#[test]
fn postgres_a_push_holds_a_history_row_it_cannot_open() {
    on_postgres(a_push_holds_a_history_row_it_cannot_open);
}

/// A device whose key store holds none of the keys, as after its file is lost,
/// over a database with a preference and a belief that another one sealed.
fn a_pull_with_a_lost_key_store_replaces_neither<S: Records>(split: &Split<S>) {
    let stamped = |as_of: &str| PersonaPreference {
        bank_id: BANK.into(),
        context: Some("why".into()),
        as_of: as_of.into(),
        ..preference("pref-held")
    };
    let held = &split.foreign;
    let written = held.writer.put_preference_state(&stamped(OLD), "agent");
    written.expect("preference");
    held.write_belief("belief-held", RECENT);
    let (server, _relay, _kms) = serve(&[BANK]);
    let store = sqlite();
    let peer = Device {
        writer: Arc::clone(&store),
        store: Arc::clone(&store),
    };
    let newer = peer.writer.put_preference_state(&stamped(RECENT), "agent");
    newer.expect("preference");
    peer.write_belief("belief-held", RECENT);
    let banks = [BANK.to_owned()];
    let cfg = paired_cfg("dev-peer", &store, server.addr());
    crate::client::push(&cfg, &banks).expect("push");
    let receiver = SyncClientConfig {
        device_id: "dev-b".into(),
        ..split.own.config(server.addr())
    };

    let mut dead = Vec::new();
    for _ in 0..2 {
        pull(&receiver, &banks).expect("pull");
        let open = split
            .own
            .store
            .dead_letter_list(BANK, DeadLetterStatus::Open, 10)
            .expect("dead letters");
        assert_eq!(open.len(), 1, "{dead:?}");
        assert_eq!(open[0].reason_code, "held_row_unopenable");
        let listed: serde_json::Value = serde_json::from_str(&open[0].envelope_json).expect("json");
        dead.push(listed["entity_kind"].as_str().expect("kind").to_owned());
        ack_skip(&receiver, BANK, &open[0].sync_mutation_id, RECENT).expect("ack");
    }
    dead.sort_unstable();
    assert_eq!(dead, ["belief", "persona"]);

    let kept = held.store.get_preference(BANK, "pref-held").expect("read");
    let kept = kept.expect("held");
    assert_eq!(
        (kept.as_of.as_str(), kept.context.as_deref()),
        (OLD, Some("why"))
    );
    server.stop();
}

#[test]
fn sqlite_a_pull_with_a_lost_key_store_replaces_neither() {
    on_sqlite(a_pull_with_a_lost_key_store_replaces_neither);
}

#[test]
fn postgres_a_pull_with_a_lost_key_store_replaces_neither() {
    on_postgres(a_pull_with_a_lost_key_store_replaces_neither);
}

#[test]
fn sqlite_a_push_holds_what_it_cannot_open() {
    on_sqlite(a_push_holds_what_it_cannot_open);
}

#[test]
fn postgres_a_push_holds_what_it_cannot_open() {
    on_postgres(a_push_holds_what_it_cannot_open);
}

#[test]
fn sqlite_status_and_pull_pass_over_what_cannot_open() {
    on_sqlite(status_and_pull_pass_over_what_cannot_open);
}

#[test]
fn postgres_status_and_pull_pass_over_what_cannot_open() {
    on_postgres(status_and_pull_pass_over_what_cannot_open);
}

#[test]
fn sqlite_a_pushed_record_that_meets_a_shut_one_is_a_dead_letter() {
    on_sqlite(a_pushed_record_that_meets_a_shut_one_is_a_dead_letter);
}

#[test]
fn postgres_a_pushed_record_that_meets_a_shut_one_is_a_dead_letter() {
    on_postgres(a_pushed_record_that_meets_a_shut_one_is_a_dead_letter);
}

#[test]
fn sqlite_a_pulled_record_that_meets_a_shut_one_is_a_dead_letter() {
    on_sqlite(a_pulled_record_that_meets_a_shut_one_is_a_dead_letter);
}

#[test]
fn postgres_a_pulled_record_that_meets_a_shut_one_is_a_dead_letter() {
    on_postgres(a_pulled_record_that_meets_a_shut_one_is_a_dead_letter);
}
