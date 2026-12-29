// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `matched_words` list of each hit, on
//! both backends.
//!
//! ## Owns
//! - The listed words for a hit found by its words or by meaning alone
//! - The absence of words held by another hit, another bank or an erased item
//! - Result order, which the list does not move
//!
//! ## Does not own
//! - The word rules themselves (`clio-store`'s `lexical_digest_tests`)
//! - Retrieval scoring, dedup, or context composition
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Each hit is read in its serialized form, which is what a caller receives.

use crate::fixtures_tests as fx;
use crate::hybrid::HybridRetriever;
use crate::types::RetrieveRequest;
use clio_store::{
    ComplianceStore, DEFAULT_EMBEDDING_MODEL, IndexStore, PostgresStore, ScopedSchema, Store,
    SubjectEraseSpec, VectorSlot, lock_pg_test,
};
use clio_types::MemoryItem;
use serde_json::{Value, json};
use std::sync::Arc;

// A fresh salt per run: no assertion fixes a hash.
static SALT: std::sync::LazyLock<[u8; 16]> = std::sync::LazyLock::new(rand::random);

fn retriever<S: Store + IndexStore + 'static>(store: &Arc<S>) -> HybridRetriever {
    HybridRetriever::new(
        Arc::clone(store) as Arc<dyn Store>,
        Arc::clone(store) as Arc<dyn IndexStore>,
    )
}

/// Store an item and index the text the word search indexes for it.
fn put<S: Store + IndexStore>(store: &Arc<S>, item: &MemoryItem) {
    store.create_memory_item(item, "agent").unwrap();
    let text = clio_index::lexical_text(item).unwrap();
    store
        .put_lexical_doc(&item.bank_id, &item.id, &text)
        .unwrap();
}

fn put_meaning<S: Store + IndexStore>(store: &Arc<S>, id: &str, vector: Vec<f32>) {
    store
        .upsert_vector(&VectorSlot {
            item_id: id.into(),
            bank_id: "bank".into(),
            model_id: DEFAULT_EMBEDDING_MODEL.into(),
            embedding: vector,
        })
        .unwrap();
}

/// The id and listed words of each hit, in result order.
fn listed(retriever: &HybridRetriever, query: &str) -> Vec<(String, Value)> {
    let out = retriever
        .retrieve(&RetrieveRequest::new("bank", query))
        .expect("retrieve");
    out.hits
        .iter()
        .map(|hit| {
            let wire = serde_json::to_value(hit).unwrap();
            let id = wire["item_id"].as_str().unwrap().to_owned();
            (id, wire["matched_words"].clone())
        })
        .collect()
}

fn words_found_in_the_text<S: Store + IndexStore + 'static>(store: &Arc<S>) {
    let mut item = fx::item(
        "A",
        "bank",
        "The team was running releases on Fridays at the café",
    );
    item.snapshot = Some(json!({"region": "frankfurt"}));
    put(store, &item);

    assert_eq!(
        listed(&retriever(store), "RUN release friday Cafe frankfurt zebra"),
        [(
            "A".to_owned(),
            json!(["run", "release", "friday", "cafe", "frankfurt"])
        )]
    );
}

fn found_by_meaning_alone<S: Store + IndexStore + 'static>(store: &Arc<S>) {
    let item = fx::item("A", "bank", "quarterly revenue forecast");
    store.create_memory_item(&item, "agent").unwrap();
    put_meaning(store, "A", fx::vector(3));
    let mut retriever = retriever(store);
    retriever.set_embedder(Arc::new(fx::FixedEmbedder {
        vector: fx::vector(3),
    }));

    assert_eq!(
        listed(&retriever, "money outlook"),
        [("A".to_owned(), json!([]))]
    );
}

fn no_word_from_elsewhere<S: Store + IndexStore + ComplianceStore + 'static>(store: &Arc<S>) {
    put(store, &fx::item("one", "bank", "amber note"));
    put(store, &fx::item("two", "bank", "basalt note"));
    put(store, &fx::item("far", "other-bank", "cobalt note"));
    let mut gone = fx::item("gone", "bank", "dolomite note");
    gone.subject_id = "subj-gone".into();
    put(store, &gone);
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: "bank",
            subject_id: "subj-gone",
            request_id: "req",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-01-02T00:00:00Z",
            salt: &SALT[..],
            slot: None,
            banks: None,
        })
        .unwrap();

    let mut hits = listed(&retriever(store), "amber basalt cobalt dolomite");
    hits.sort_by(|a, b| a.0.cmp(&b.0));

    assert_eq!(
        hits,
        [
            ("one".to_owned(), json!(["amber"])),
            ("two".to_owned(), json!(["basalt"])),
        ]
    );
}

/// The first hit holds one query word and the second holds four, so an order
/// that followed the lists would swap them.
fn order_is_not_moved<S: Store + IndexStore + 'static>(store: &Arc<S>) {
    put(store, &fx::item("both", "bank", "alpha zulu"));
    put(
        store,
        &fx::item("words", "bank", "alpha bravo charlie delta"),
    );
    put_meaning(store, "both", fx::vector(3));
    let mut retriever = retriever(store);
    retriever.set_embedder(Arc::new(fx::FixedEmbedder {
        vector: fx::vector(3),
    }));

    assert_eq!(
        listed(&retriever, "alpha bravo charlie delta"),
        [
            ("both".to_owned(), json!(["alpha"])),
            (
                "words".to_owned(),
                json!(["alpha", "bravo", "charlie", "delta"])
            ),
        ]
    );
}

fn on_postgres(case: fn(&Arc<PostgresStore>)) {
    let Ok(url) = std::env::var("CLIO_DATABASE_URL") else {
        eprintln!("skip the Postgres matched words: CLIO_DATABASE_URL is not set");
        return;
    };
    let _guard = lock_pg_test();
    let schema = ScopedSchema::new(&url);
    case(&Arc::new(schema.open()));
}

#[test]
fn sqlite_words_found_in_the_text_are_listed() {
    words_found_in_the_text(&fx::store());
}

#[test]
fn postgres_words_found_in_the_text_are_listed() {
    on_postgres(words_found_in_the_text);
}

#[test]
fn sqlite_a_hit_found_by_meaning_alone_lists_no_word() {
    found_by_meaning_alone(&fx::store());
}

#[test]
fn postgres_a_hit_found_by_meaning_alone_lists_no_word() {
    on_postgres(found_by_meaning_alone);
}

#[test]
fn sqlite_no_word_of_another_hit_bank_or_erased_item_is_listed() {
    no_word_from_elsewhere(&fx::store());
}

#[test]
fn postgres_no_word_of_another_hit_bank_or_erased_item_is_listed() {
    on_postgres(no_word_from_elsewhere);
}

#[test]
fn sqlite_the_lists_do_not_move_the_result_order() {
    order_is_not_moved(&fx::store());
}

#[test]
fn postgres_the_lists_do_not_move_the_result_order() {
    on_postgres(order_is_not_moved);
}
