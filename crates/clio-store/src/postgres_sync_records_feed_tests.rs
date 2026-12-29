// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the Postgres record change feeds and the journal append.
//!
//! ## Owns
//! - `journal_append_pg`, `feed_items_pg`, `feed_assoc_pg`, `feed_triples_pg`,
//!   `feed_persona_stable_pg`, and `feed_persona_prefs_pg`
//!
//! ## Does not own
//! - The persona/belief apply primitives (`postgres_sync_records_tests`)
//!
//! ## Boundary
//!
//! Tests here break when Postgres feed SQL changes; they never change it.

#![allow(clippy::assert_is_empty)]

use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::content_read_errors::content_read_errors_tests::stores_without_the_key;
use crate::db_url::postgres_url_from_env;
use crate::persona_store::PersonaStore;
use crate::persona_store::persona_store_persona_tests::pref;
use crate::pg_lock::lock_pg_test;
use crate::pg_scoped_schema::ScopedSchema;
use crate::sync_store::SyncStore;
use crate::test_unique::unique;
use crate::{DekProvider, LocalDevKms, PostgresStore};
use std::sync::Arc;

fn open_pg() -> PostgresStore {
    let url = postgres_url_from_env();
    let kms = Arc::new(LocalDevKms::new()) as Arc<dyn DekProvider>;
    PostgresStore::open(&url, kms).expect("postgres")
}

#[test]
#[allow(clippy::too_many_lines)]
fn pg_sync_record_feeds_and_journal_cover_every_body() {
    use crate::store::Store;
    use crate::sync_store::SyncJournalRow;

    let _guard = lock_pg_test();
    let s = open_pg();
    let bank = unique("pg-feed");

    let row = SyncJournalRow {
        seq: 0,
        sync_mutation_id: unique("mut"),
        bank_id: bank.clone(),
        entity_kind: "item".into(),
        entity_id: unique("item"),
        op: "upsert".into(),
        transaction_time: "2026-01-01T00:00:00Z".into(),
        device_id: "dev-a".into(),
        content_hash: "hash-a".into(),
        content_sealed: None,
        client_encrypted: false,
        admission_receipt: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        copy_owner: None,
    };
    let first = super::journal_append_pg(&s, &row, false).expect("append");
    assert!(first.inserted);
    assert_eq!(first.seq, 1);
    let again = super::journal_append_pg(&s, &row, false).expect("replay");
    assert!(!again.inserted);
    assert_eq!(again.seq, 1);

    let item_id = unique("pg-feed-item");
    let item = clio_types::MemoryItem {
        id: item_id.clone(),
        bank_id: bank.clone(),
        subject_id: unique("pg-feed-subject"),
        kind: clio_types::ItemKind::Semantic,
        category: Some(clio_types::SemanticCategory::TaskSpec),
        episodic_type: None,
        epistemic_kind: clio_types::EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        admission_score: Some(0.5),
        source_ref: None,
        snapshot: Some(serde_json::json!({"k": "v"})),
        gist: Some("gist".into()),
        valid_from: "2026-01-01T00:00:00Z".into(),
        valid_until: None,
        tx_from: "2026-01-01T00:00:00Z".into(),
        tx_until: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        context: None,
    };
    s.create_memory_item(&item, "agent").expect("item");
    let items = super::feed_items_pg(&s, &bank, "1970-01-01T00:00:00Z", 200).expect("items");
    let found = items
        .iter()
        .find(|r| r.entity_id == item_id)
        .expect("item row");
    assert_eq!(found.entity_kind, "item");
    assert_eq!(found.op, "upsert");
    assert!(
        super::feed_items_pg(&s, &bank, "9999-01-01T00:00:00Z", 200)
            .expect("items")
            .is_empty()
    );

    let edge = crate::model::AssocEdgeRecord {
        id: unique("pg-feed-edge"),
        bank_id: bank.clone(),
        source_id: item_id.clone(),
        target_id: item_id.clone(),
        assoc_kind: crate::model::AssocKind::Explicit,
        relationship: Some("related".into()),
        weight: 0.5,
        last_updated_at: "2026-01-01T00:00:00Z".into(),
    };
    s.put_assoc_edge(&edge).expect("assoc");
    let assoc = super::feed_assoc_pg(&s, &bank, "1970-01-01T00:00:00Z", 200).expect("assoc");
    assert_eq!(assoc.len(), 1);
    assert_eq!(assoc[0].entity_kind, "assoc_edge");
    assert_eq!(assoc[0].entity_id, edge.id);

    let triple_item_id = unique("pg-feed-triple-item");
    let mut carrier = item.clone();
    carrier.id.clone_from(&triple_item_id);
    carrier.subject_id = unique("pg-feed-triple-subject");
    carrier.kind = clio_types::ItemKind::Episodic;
    carrier.category = None;
    carrier.episodic_type = Some(clio_types::EpisodicType::Triple);
    let triple = clio_types::TripleRecord {
        id: unique("pg-feed-triple"),
        bank_id: bank.clone(),
        item_id: triple_item_id.clone(),
        subject: "Alice".into(),
        predicate: "lives_in".into(),
        object: "Boston".into(),
        epistemic_kind: clio_types::EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        valid_from: "2026-01-01T00:00:00Z".into(),
        valid_until: None,
        tx_from: "2026-01-01T00:00:00Z".into(),
        tx_until: None,
        snapshot_ref: None,
        gist_ref: None,
        context: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: None,
    };
    s.commit_triple_add(&carrier, &triple, false, "agent")
        .expect("triple");
    assert!(
        super::feed_triples_pg(&s, &bank, "2026-01-01T00:00:00Z", 200)
            .expect("triples")
            .is_empty()
    );
    s.triple_end(
        &bank,
        "Alice",
        "lives_in",
        Some("Boston"),
        "2026-02-01T00:00:00Z",
        "2026-02-01T00:00:00Z",
    )
    .expect("end");
    let triples = super::feed_triples_pg(&s, &bank, "2026-01-01T00:00:00Z", 200).expect("triples");
    assert_eq!(triples.len(), 1);
    assert_eq!(triples[0].entity_kind, "triple");
    assert_eq!(triples[0].op, "invalidate");

    let stable = clio_types::PersonaStableEntry {
        bank_id: bank.clone(),
        key: "style".into(),
        value: "terse".into(),
        confidence: Some(0.8),
        source: "explicit".into(),
        source_ref: Some("ev".into()),
        context: Some("stable ctx".into()),
        admission_score: 0.5,
        as_of: "2026-01-01".into(),
        valid_until: None,
    };
    s.persona_stable_put(&stable, "agent").expect("stable");
    let stable_feed =
        super::feed_persona_stable_pg(&s, &bank, "1970-01-01T00:00:00Z", 200).expect("stable feed");
    assert_eq!(stable_feed.len(), 1);
    let entry_row = stable_feed[0].1.as_ref().expect("opened");
    assert_eq!(entry_row.value, "terse");
    assert_eq!(entry_row.context.as_deref(), Some("stable ctx"));
    assert!(
        super::feed_persona_stable_pg(&s, &bank, "9999-01-01T00:00:00Z", 200)
            .expect("stable feed")
            .is_empty()
    );

    let preference = clio_types::PersonaPreference {
        bank_id: bank.clone(),
        key: "verbosity".into(),
        value: 0.4,
        trend: 0.1,
        confidence: Some(0.7),
        source: "inferred".into(),
        source_ref: Some("ev".into()),
        context: Some("pref ctx".into()),
        admission_score: 0.5,
        as_of: "2026-01-01".into(),
    };
    s.persona_preference_put(&preference, "agent")
        .expect("pref");
    let pref_feed =
        super::feed_persona_prefs_pg(&s, &bank, "1970-01-01T00:00:00Z", 200).expect("pref feed");
    assert_eq!(pref_feed.len(), 1);
    let pref_row = pref_feed[0].1.as_ref().expect("opened");
    assert!((pref_row.value - 0.4).abs() < 1e-12);
    assert_eq!(pref_row.context.as_deref(), Some("pref ctx"));

    let empty_bank = unique("pg-feed-empty");
    assert!(
        super::feed_items_pg(&s, &empty_bank, "1970-01-01T00:00:00Z", 200)
            .expect("items")
            .is_empty()
    );
    assert!(
        super::feed_assoc_pg(&s, &empty_bank, "1970-01-01T00:00:00Z", 200)
            .expect("assoc")
            .is_empty()
    );
    assert!(
        super::feed_triples_pg(&s, &empty_bank, "1970-01-01T00:00:00Z", 200)
            .expect("triples")
            .is_empty()
    );
    assert!(
        super::feed_persona_stable_pg(&s, &empty_bank, "1970-01-01T00:00:00Z", 200)
            .expect("stable")
            .is_empty()
    );
    assert!(
        super::feed_persona_prefs_pg(&s, &empty_bank, "1970-01-01T00:00:00Z", 200)
            .expect("prefs")
            .is_empty()
    );
}

/// A NULL preference `trend` is allowed by the schema; the feed reports it.
#[test]
fn pg_preference_feed_reports_a_null_trend_and_the_store_keeps_working() {
    let _guard = lock_pg_test();
    let scoped = ScopedSchema::new(&postgres_url_from_env());
    let s = scoped.open();
    scoped
        .execute(
            "INSERT INTO persona_preferences
                 (id, bank_id, attr_key, value, source, admission_score, as_of,
                  created_at, updated_at)
             VALUES ('p', 'b', 'k', 0.5, 'user', 0.5, 't0', 't0', 't0')",
        )
        .expect("a row with no trend");
    let feed = || super::feed_persona_prefs_pg(&s, "b", "", 10);
    let err = feed().map(drop).expect_err("feed");
    assert_eq!(err.code, clio_types::ErrorCode::ConfigCorrupt);
    scoped
        .execute("UPDATE persona_preferences SET trend = 0")
        .expect("repair");
    assert_eq!(feed().expect("the next call").len(), 1);
}

#[test]
fn a_postgres_preference_push_needs_the_key_of_the_row() {
    let _guard = lock_pg_test();
    let held = open_pg();
    let bank = unique("pg-carried-push");
    let mut preference = pref(&bank, "verbosity", 0.4, 0.1, 0.6);
    preference.context = Some("why".into());
    held.put_preference_state(&preference, "agent").unwrap();

    for (kms, _) in stores_without_the_key() {
        let other = PostgresStore::open(&postgres_url_from_env(), kms).unwrap();
        let sent = other.feed_persona_preferences(&bank, "", 10).unwrap();
        assert_eq!(sent[0].1.as_ref().unwrap_err(), "verbosity");
        let read = other.get_preference(&bank, "verbosity").unwrap().unwrap();
        assert_eq!(read.context, None);
    }
}

#[test]
fn a_postgres_belief_push_needs_the_key_of_its_context() {
    let _guard = lock_pg_test();
    let held = open_pg();
    let (bank, id) = (
        unique("pg-carried-belief-push"),
        unique("pg-carried-belief"),
    );
    let belief = mk_belief(&id, &bank, &unique("pg-carried-subject"));
    held.create_belief(&belief, "agent").unwrap();
    // The context is sealed under a key that the first store does not hold.
    open_pg()
        .correct_belief_context(&bank, &id, "why", "reason", "agent")
        .unwrap();

    let sent = held.feed_beliefs(&bank, "", 10).unwrap();
    assert_eq!(sent[0].1.as_ref().unwrap_err(), &id);
}
