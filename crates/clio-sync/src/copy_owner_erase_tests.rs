// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what an erasure leaves in the stored sync
//! copies: nothing of the subject that any key this node holds can open.
//!
//! ## Owns
//! - Every kind of change, in every table that stores copies, sealed and plain,
//!   on both backends
//! - A contested link's journal row, conflict row, and dead letter together
//! - The push watermarks an erasure leaves, and the rows the next push selects
//! - The copies of other owners an erasure keeps
//!
//! ## Does not own
//! - The changes themselves (`copy_owner_fixtures`)
//! - The guard that every table with a payload column is a [`CopyTable`]
//!   (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_tests::{earlier_letter, earlier_row};
use super::{journal_content, opened_content, record_copy_owners};
use crate::apply::ApplyOutcome;
use crate::apply::apply_freshness::test_engine;
use crate::apply_fixtures::{edge, fixture, item, run_apply};
use crate::client::client_tests::paired_key;
use crate::copy_owner_fixtures::{CHANGES, EARLIER_TRIPLE, STAMP, Subject, store_copy, wire};
use crate::credential_fixtures::secret;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_TRIPLE, SyncContent, decode_watermark, encode_cursor,
    encode_watermark, join_watermark_body,
};
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    AssocEdgeRecord, AssocKind, ComplianceStore, CopyTable, DeadLetterStatus, DekProvider,
    ERASED_SYNC_PAYLOAD, HUB_DISTILL_EDGE_RELATIONSHIP, LocalDevKms, PostgresStore, ScopedSchema,
    Store, SyncStore,
};
use std::sync::Arc;

/// Everything this node reads in the bank's copies of one table: the row as it
/// is stored, and the payload each key the node holds opens.
fn readable(
    store: &impl SyncStore,
    kms: &dyn DekProvider,
    table: CopyTable,
    bank: &str,
) -> Vec<String> {
    let key = paired_key();
    match table {
        CopyTable::Journal => store
            .journal_list_since(bank, 0, 50)
            .expect("journal")
            .iter()
            .map(|row| format!("{row:?} {:?}", journal_content(row, &[&key], Some(kms))))
            .collect(),
        CopyTable::DeadLetter => store
            .dead_letter_list(bank, DeadLetterStatus::Open, 50)
            .expect("dead letters")
            .iter()
            .map(|row| {
                let opened = serde_json::from_str(&row.envelope_json)
                    .ok()
                    .and_then(|m| opened_content(&m, &[&key]));
                format!("{row:?} {opened:?}")
            })
            .collect(),
    }
}

fn an_erasure_leaves_no_readable_copy(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let mut left = Vec::new();
    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        for change in CHANGES {
            for sealed in [true, false] {
                let case = format!("{change}, {table:?}, sealed: {sealed}");
                let subject = Subject::seed(store);
                store_copy(store, kms, table, subject.change(change), sealed);
                let before = readable(store, kms, table, &subject.bank);
                assert_eq!(before.len(), 1, "{case}");
                assert!(before[0].contains(&subject.marker), "{case}: {before:?}");

                subject.erase(store);

                let after = readable(store, kms, table, &subject.bank);
                assert_eq!(after.len(), 1, "{case}: the row itself stays");
                if after[0].contains(&subject.marker) || after[0].contains(&subject.id) {
                    left.push(case);
                }
            }
        }
    }
    assert!(
        left.is_empty(),
        "copies an erasure left readable: {left:#?}"
    );
}

#[test]
fn an_erasure_leaves_no_readable_copy_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_readable_copy(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_readable_copy_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_readable_copy(store, kms));
}

/// Run `check` in a private schema: the shared one holds beliefs of other
/// tests, and a triple is not looked up in a database whose beliefs this key
/// store did not seal.
fn on_postgres(check: impl FnOnce(&PostgresStore, &dyn DekProvider)) {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = ScopedSchema::new(&url);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres");
    check(&store, kms.as_ref());
}

/// Once an erasure has removed a triple, a close of it whose sender named no
/// subject cannot be attributed to anyone, so no copy of it stays readable: not
/// one an earlier build left behind, and not one that arrives afterwards. Before
/// any erasure such a close is kept as it is.
fn an_erasure_leaves_no_readable_close_it_cannot_attribute(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let early = Subject::seed(store);
    let mut unmatched = early.change(EARLIER_TRIPLE);
    unmatched.bank = early.name("a bank without the triple");
    store_copy(store, kms, CopyTable::Journal, unmatched.clone(), false);
    let kept = readable(store, kms, CopyTable::Journal, &unmatched.bank);
    assert!(kept[0].contains(&early.marker), "no erasure yet: {kept:?}");

    let mut left = Vec::new();
    let mut check = |subject: &Subject, table: CopyTable, case: String| {
        let copies = readable(store, kms, table, &subject.bank);
        assert_eq!(copies.len(), 1, "{case}: the row itself stays");
        if copies[0].contains(&subject.marker) {
            left.push(case);
        }
    };
    for sealed in [true, false] {
        let behind = Subject::seed(store);
        let close = behind.change(EARLIER_TRIPLE);
        let row = earlier_row(store, kms, &behind, EARLIER_TRIPLE, sealed);
        let envelope = serde_json::to_string(&wire(&close, sealed)).expect("envelope");
        let letter = earlier_letter(&behind.bank, &close.sync_mutation_id, envelope);
        // Stored after the erasure, as copies its build did not reach are.
        behind.erase(store);
        store.journal_append(&row).expect("journal");
        store.dead_letter_open(&letter).expect("dead letter");
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        for table in [CopyTable::Journal, CopyTable::DeadLetter] {
            check(
                &behind,
                table,
                format!("left behind, {table:?}, sealed: {sealed}"),
            );
            let late = Subject::seed(store);
            late.erase(store);
            store_copy(store, kms, table, late.change(EARLIER_TRIPLE), sealed);
            check(&late, table, format!("late, {table:?}, sealed: {sealed}"));
        }
        // An earlier server's record of a row too large for a pull page holds
        // the row itself.
        let large = Subject::seed(store);
        let row = earlier_row(store, kms, &large, EARLIER_TRIPLE, sealed);
        let whole = row.content_sealed.clone().expect("content");
        let record = earlier_letter(&large.bank, &row.sync_mutation_id, whole);
        large.erase(store);
        store.journal_append(&row).expect("journal");
        store.dead_letter_open(&record).expect("dead letter");
        record_copy_owners(store, &[&paired_key()], Some(kms)).expect("backfill");
        let records = store.dead_letter_list(&large.bank, DeadLetterStatus::Open, 50);
        let kept = records.expect("dead letters").remove(0).envelope_json;
        assert_eq!(kept, ERASED_SYNC_PAYLOAD, "whole row, sealed: {sealed}");
    }
    assert!(left.is_empty(), "closes left readable: {left:#?}");
}

#[test]
fn an_erasure_leaves_no_readable_close_it_cannot_attribute_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_readable_close_it_cannot_attribute(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_readable_close_it_cannot_attribute_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_readable_close_it_cannot_attribute(store, kms));
}

/// A plain link's id holds its relationship. One link that was applied,
/// contested, and refused leaves that id in the journal, the conflict list, and
/// the dead letters, and one erasure clears all three.
fn an_erasure_leaves_no_relationship_of_a_contested_link(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = Subject::seed(store);
    let link = subject.change(ENTITY_KIND_ASSOC);
    store_copy(store, kms, CopyTable::Journal, link.clone(), false);
    let mut older = link.clone();
    older.sync_mutation_id = subject.name("older change");
    older.transaction_time = "2025-12-31T00:00:00Z".into();
    let mut content = older.content_value().clone();
    content["last_updated_at"] = serde_json::json!(older.transaction_time);
    older.content_hash = crate::apply_fixtures::hash_of(&content);
    older.content = SyncContent::Plain(content);
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    assert_eq!(
        run_apply(&engine, &older).expect("apply"),
        ApplyOutcome::ConflictLoser
    );
    let mut refused = link;
    refused.sync_mutation_id = subject.name("refused change");
    store_copy(store, kms, CopyTable::DeadLetter, refused, false);
    let copies = || {
        let conflicts = store.conflict_list(&subject.bank, 50).expect("conflicts");
        [
            readable(store, kms, CopyTable::Journal, &subject.bank).join("\n"),
            readable(store, kms, CopyTable::DeadLetter, &subject.bank).join("\n"),
            format!("{conflicts:?}"),
        ]
    };
    for copy in copies() {
        assert!(copy.contains(&subject.marker), "{copy}");
    }

    subject.erase(store);

    for copy in copies() {
        assert!(!copy.contains(&subject.marker), "{copy}");
    }
}

#[test]
fn an_erasure_leaves_no_relationship_of_a_contested_link_on_sqlite() {
    let (store, kms) = fixture();
    an_erasure_leaves_no_relationship_of_a_contested_link(store.as_ref(), kms.as_ref());
}

#[test]
fn an_erasure_leaves_no_relationship_of_a_contested_link_on_postgres() {
    on_postgres(|store, kms| an_erasure_leaves_no_relationship_of_a_contested_link(store, kms));
}

/// An erasure leaves every push watermark of its banks its stamp alone, whatever
/// row it names, and the feed then selects every row of that stamp that is left.
/// The erasure of the shared slot reaches every bank, the one of an own slot its
/// bank alone.
fn an_erasure_drops_the_entity_of_every_push_watermark(
    store: &(impl Store + SyncStore + ComplianceStore),
    sql: impl Fn(&str),
) {
    for on_shared in [true, false] {
        let (bank, id) = (secret("bank"), secret("subject"));
        if on_shared {
            sql(&on_shared_slot(&[&bank], &id));
        }
        let subject = Subject::seed_as(store, bank, id);
        an_erasure_drops_the_entity_of_its_push_watermarks(store, &subject, on_shared);
    }
}

fn an_erasure_drops_the_entity_of_its_push_watermarks(
    store: &(impl Store + SyncStore + ComplianceStore),
    subject: &Subject,
    on_shared: bool,
) {
    let kept = Subject::seed(store);
    let (source, target) = (subject.name("source"), subject.name("target"));
    let erased = clio_store::explicit_id(&subject.bank, &source, &target, &subject.marker);
    store
        .put_assoc_edge(&edge(&subject.bank, &erased, &source, &target, STAMP))
        .expect("erased link");
    // The other subject's links in the same bank sort on both sides of it.
    let [first_item, last_item] = ["a", "z"].map(|end| format!("{end}-item-{}", kept.id));
    let links = ["a", "z"].map(|end| format!("{end}-link-{}", kept.id));
    for (link, end) in links.iter().zip([&first_item, &last_item]) {
        kept_item(store, subject, &kept, end);
        store
            .put_assoc_edge(&edge(&subject.bank, link, &first_item, end, STAMP))
            .expect("kept link");
    }
    let watermarks = [
        (&subject.bank, "push_wm:assoc_edge", &erased),
        (&subject.bank, "push_wm:persona_stable", &subject.marker),
        (&subject.bank, "push_wm", &erased),
        (&kept.bank, "push_wm:assoc_edge", &erased),
    ];
    for (bank, label, entity) in watermarks {
        let token = encode_watermark(bank, &join_watermark_body(STAMP, entity));
        store.cursor_set(bank, label, &token).expect("watermark");
    }
    let server_cursor = encode_cursor(&subject.bank, 7);
    store
        .cursor_set(&subject.bank, "push", &server_cursor)
        .expect("server cursor");

    subject.erase(store);

    for (bank, label, entity) in watermarks {
        let token = store.cursor_get(bank, label).expect("read").expect("kept");
        let reached = on_shared || *bank == subject.bank;
        assert_eq!(
            decode_watermark(bank, &token).expect("the token still decodes"),
            join_watermark_body(STAMP, if reached { "" } else { entity }),
            "{label}, shared slot: {on_shared}"
        );
    }
    assert_eq!(
        store.cursor_get(&subject.bank, "push").expect("read"),
        Some(server_cursor)
    );
    let selected: Vec<String> = store
        .feed_assoc(&subject.bank, &join_watermark_body(STAMP, ""), 10)
        .expect("feed")
        .into_iter()
        .map(|row| row.entity_id)
        .collect();
    assert_eq!(selected, links, "no remaining row is skipped");
}

/// An item of `kept` in the bank `erased` is erased in.
fn kept_item(store: &impl Store, erased: &Subject, kept: &Subject, id: &str) {
    let item = item(&erased.bank, id, &kept.id, STAMP, "kept");
    store.create_memory_item(&item, "seed").expect("kept item");
}

#[test]
fn an_erasure_drops_the_entity_of_every_push_watermark_on_sqlite() {
    let (store, _kms) = fixture();
    an_erasure_drops_the_entity_of_every_push_watermark(store.as_ref(), |statement| {
        store.test_execute(statement).expect("sql");
    });
}

#[test]
fn an_erasure_drops_the_entity_of_every_push_watermark_on_postgres() {
    on_postgres(|store, _kms| {
        an_erasure_drops_the_entity_of_every_push_watermark(store, |statement| {
            store.test_execute(statement).expect("sql");
        });
    });
}

/// An erased item keeps its row, and so does an item distilled from it. Neither
/// has content left, so a push that selects their stamp again must not get them.
fn the_item_feed_leaves_out_the_items_an_erasure_emptied(
    store: &(impl Store + SyncStore + ComplianceStore),
) {
    let subject = Subject::seed(store);
    let kept = Subject::seed(store);
    for id in ["a-kept", "m-distilled", "z-kept"] {
        kept_item(store, &subject, &kept, id);
    }
    store
        .put_assoc_edge(&AssocEdgeRecord {
            assoc_kind: AssocKind::Explicit,
            relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.into()),
            ..edge(
                &subject.bank,
                "distilled",
                "m-distilled",
                &subject.name("source"),
                STAMP,
            )
        })
        .expect("distilled link");
    let selected = || -> Vec<String> {
        store
            .feed_items(&subject.bank, &join_watermark_body(STAMP, ""), 10)
            .expect("feed")
            .into_iter()
            .map(|row| row.entity_id)
            .collect()
    };
    assert_eq!(selected().len(), 6, "three items of each subject");

    subject.erase(store);

    assert_eq!(selected(), ["a-kept", "z-kept"]);
}

#[test]
fn the_item_feed_leaves_out_the_items_an_erasure_emptied_on_sqlite() {
    let (store, _kms) = fixture();
    the_item_feed_leaves_out_the_items_an_erasure_emptied(store.as_ref());
}

#[test]
fn the_item_feed_leaves_out_the_items_an_erasure_emptied_on_postgres() {
    on_postgres(|store, _kms| the_item_feed_leaves_out_the_items_an_erasure_emptied(store));
}

/// The copies of another subject stay readable in the same tables, and so does a
/// triple close whose sender said the triple is no one's.
#[test]
fn an_erasure_keeps_the_copies_of_other_owners() {
    let (store, kms) = fixture();
    let erased = Subject::seed(store.as_ref());
    let mut kept = Subject::seed(store.as_ref());
    // Both subjects have records in the bank the erasure runs in.
    let bank = std::mem::replace(&mut kept.bank, erased.bank.clone());
    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        for owner in [serde_json::json!(kept.id), serde_json::Value::Null] {
            let mut close = kept.change(ENTITY_KIND_TRIPLE);
            close.sync_mutation_id = format!("{bank} {table:?} {owner}");
            let mut content = close.content_value().clone();
            content["object"] = serde_json::json!(erased.marker);
            content["note"] = serde_json::json!(kept.marker);
            content["subject_id"] = owner;
            close.content_hash = crate::apply_fixtures::hash_of(&content);
            close.content = crate::protocol::SyncContent::Plain(content);
            store_copy(store.as_ref(), kms.as_ref(), table, close, true);
        }
    }

    erased.erase(store.as_ref());

    for table in [CopyTable::Journal, CopyTable::DeadLetter] {
        let copies = readable(store.as_ref(), kms.as_ref(), table, &erased.bank);
        assert_eq!(copies.len(), 2, "{table:?}");
        for copy in copies {
            assert!(copy.contains(&kept.marker), "{table:?}: {copy}");
        }
    }
}
