// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a write of a unit works on what
//! is stored once it holds its locks: a write or an erasure that commits while
//! it waits is neither overwritten nor undone.
//!
//! ## Owns
//! - The two-session cases of the three calls that re-project a unit: the
//!   update, the compare-and-set and the discard cascade
//! - The two-session cases of the writes that store text read before an
//!   erasure: a commit, a revision, an item update and a correction
//! - The two-session cases of a unit whose source is itself a unit that an
//!   erasure of another subject is purging
//!
//! ## Does not own
//! - What a re-projection writes (`postgres_distilled_unit_tests`)
//! - The wait probes (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! Changes to when a re-projection reads its item, or to the locks it takes
//! first, should normally update tests here.
//!
//! Test-only. Never compiled into production builds.

use crate::audit_model::CorrectionSpec;
use crate::compliance_store::ComplianceStore;
use crate::content_read_errors::is_unreadable_content;
use crate::distilled_unit::distilled_unit_reconcile_tests::record;
use crate::distilled_unit::distilled_unit_tests::hub_item;
use crate::distilled_unit::{
    DistilledUnitRecord, HUB_DISTILL_EDGE_RELATIONSHIP, STALE_SOURCE_REMOVED,
};
use crate::distilled_unit_store::DistilledUnitStore;
use crate::erase_test_support::spec;
use crate::item_persist::seal_dual;
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::postgres::PostgresStore;
use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, is_waited_for, session_of, waiter_for,
};
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{LATER, semantic};
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode, MemoryItem};

/// A call that re-projects the current item of a unit.
#[derive(Clone, Copy, Debug)]
enum Call {
    Update,
    CompareAndSet,
    Discard,
}

const CALLS: [Call; 3] = [Call::Update, Call::CompareAndSet, Call::Discard];

/// A unit that cites a source of another subject and one of its own.
struct Cited {
    bank: String,
    unit_subject: String,
    source_subject: String,
    own_source: String,
    unit_id: String,
    unit: DistilledUnitRecord,
}

fn cited_unit(store: &PostgresStore) -> Cited {
    let bank = unique("b-reproject");
    let (unit_subject, source_subject) = (unique("s-unit"), unique("s-source"));
    let other = semantic(&bank, &source_subject, "other");
    let own = semantic(&bank, &unit_subject, "own");
    store.create_memory_item(&other, "agent").unwrap();
    store.create_memory_item(&own, "agent").unwrap();
    let unit_id = format!("hub-distill:{bank}:claims");
    let cited = [other.id.clone(), own.id.clone()];
    let item = hub_item(
        &bank,
        &unit_id,
        &unit_subject,
        "claims",
        &[&other.id, &own.id],
    );
    let unit = record(&bank, &unit_id, "claims", &cited);
    store.commit_distilled_unit(&item, &unit, "agent").unwrap();
    // An erasure finds the units of a source by this edge.
    store
        .put_assoc_edge(&AssocEdgeRecord {
            id: format!("edge-{unit_id}"),
            bank_id: bank.clone(),
            source_id: unit_id.clone(),
            target_id: other.id,
            assoc_kind: AssocKind::Explicit,
            relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.to_owned()),
            weight: 0.5,
            last_updated_at: LATER.to_owned(),
        })
        .unwrap();
    Cited {
        bank,
        unit_subject,
        source_subject,
        own_source: own.id,
        unit_id,
        unit,
    }
}

fn reproject(store: &PostgresStore, cited: &Cited, call: Call) {
    let mut stale = cited.unit.clone();
    stale.stale_reason = Some(STALE_SOURCE_REMOVED.to_owned());
    stale.stale_at = Some(LATER.to_owned());
    match call {
        Call::Update => store.update_distilled_unit(&stale, "agent").unwrap(),
        Call::CompareAndSet => {
            store
                .update_distilled_unit_if_unchanged(&cited.unit, &stale, "agent")
                .unwrap();
        }
        Call::Discard => {
            store
                .discard_item(&cited.bank, &cited.own_source, "wrong", LATER, "agent")
                .unwrap();
        }
    }
}

/// A second writer holds the subject lock and rewrites the content of the unit.
/// The re-projection waits for it and keeps what it stored.
#[test]
fn a_reprojection_keeps_what_the_writer_it_waited_for_stored() {
    for call in CALLS {
        let (_guard, store) = pg_store();
        let cited = cited_unit(&store);
        let read = store.get_memory_item(&cited.bank, &cited.unit_id);
        let mut newer = read.unwrap().unwrap();
        newer.gist = Some("newer gist".to_owned());
        let kms = store.kms().as_ref();
        let cipher = seal_dual(kms, &newer.id, &cited.unit_subject, &newer).unwrap();
        let mut other = connect();
        let mut tx = other.transaction().unwrap();
        let holder = session_of(&mut tx);
        lock_subject_write_tx(&mut tx, &cited.unit_subject).unwrap();
        tx.execute(
            "UPDATE items SET content_ciphertext = $1 WHERE id = $2",
            &[&cipher, &cited.unit_id],
        )
        .unwrap();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| reproject(&store, &cited, call));
            let waited = is_waited_for(holder, || writer.is_finished());
            tx.commit().unwrap();
            writer.join().unwrap();
            assert!(waited, "{call:?} did not wait");
        });
        let kept = store.get_memory_item(&cited.bank, &cited.unit_id);
        assert_eq!(
            kept.unwrap().unwrap().gist.as_deref(),
            Some("newer gist"),
            "{call:?}"
        );
        let record = store.get_distilled_unit(&cited.bank, &cited.unit_id);
        assert_eq!(
            record.unwrap().unwrap().stale_reason.as_deref(),
            Some(STALE_SOURCE_REMOVED),
            "{call:?}"
        );
    }
}

/// Run `write` while an erasure of the other source's subject has purged the
/// unit and not yet committed, and require that the write waits for it.
fn during_an_erasure<T: Send>(
    store: &PostgresStore,
    cited: &Cited,
    write: impl FnOnce() -> T + Send,
) -> T {
    let url = crate::db_url::postgres_url_from_env();
    let eraser = PostgresStore::open(url.as_str(), store.kms().clone()).unwrap();
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    // The erasure takes this lock after its purge and before its commit.
    tx.query_one(
        "SELECT pg_advisory_xact_lock(hashtext('persona-erase:' || $1))",
        &[&cited.bank],
    )
    .unwrap();
    std::thread::scope(|scope| {
        let erasure = scope.spawn(|| {
            eraser.erase_subject(&spec(&cited.bank, &cited.source_subject, &unique("req")))
        });
        let purging = waiter_for(holder, || erasure.is_finished());
        let writer = purging.map(|purging| {
            let writer = scope.spawn(write);
            (is_waited_for(purging, || writer.is_finished()), writer)
        });
        tx.commit().unwrap();
        let outcome = erasure.join().unwrap().unwrap();
        assert_eq!(outcome.derived_items_purged, 1);
        let (waited, writer) = writer.expect("the erasure did not stop before its commit");
        let result = writer.join().unwrap();
        assert!(waited, "the write did not wait for the erasure");
        result
    })
}

/// A re-projection that starts during an erasure brings no content back.
#[test]
fn a_reprojection_during_an_erasure_brings_no_content_back() {
    for call in CALLS {
        let (_guard, store) = pg_store();
        let cited = cited_unit(&store);
        during_an_erasure(&store, &cited, || reproject(&store, &cited, call));
        let content = store.inspect_content_ciphertext(&cited.bank, &cited.unit_id);
        assert_eq!(content.unwrap(), None, "{call:?}");
    }
}

/// A write that carries text read before the erasure.
#[derive(Clone, Copy, Debug)]
enum StaleWrite {
    Commit,
    Revise,
    Update,
    Correct,
}

/// Write `text` again as `write` does, under the id `target`.
fn write_stale(
    store: &PostgresStore,
    cited: &Cited,
    write: StaleWrite,
    text: &MemoryItem,
    target: &str,
) -> Result<(), AmError> {
    let mut item = text.clone();
    item.id = target.to_owned();
    let mut unit = cited.unit.clone();
    match write {
        StaleWrite::Commit => {
            unit.item_id = target.to_owned();
            store.commit_distilled_unit(&item, &unit, "agent")
        }
        StaleWrite::Revise => {
            unit.revision = 2;
            unit.distilled_at = LATER.to_owned();
            store.revise_distilled_unit(&unit, &item, "agent")
        }
        StaleWrite::Update => store.update_memory_item(&item, "agent"),
        StaleWrite::Correct => store
            .correct_item(&CorrectionSpec {
                bank_id: cited.bank.clone(),
                prior_item_id: cited.unit_id.clone(),
                new_item: item,
                reason: "stale".to_owned(),
                actor: "agent".to_owned(),
                timestamp: LATER.to_owned(),
            })
            .map(|_| ()),
    }
}

/// A write of text read before an erasure waits for that erasure and is then
/// refused, so the erased text is stored under no id.
#[test]
fn a_stale_write_during_an_erasure_is_refused() {
    for write in [
        StaleWrite::Commit,
        StaleWrite::Revise,
        StaleWrite::Update,
        StaleWrite::Correct,
    ] {
        let (_guard, store) = pg_store();
        let cited = cited_unit(&store);
        let read = store.get_memory_item(&cited.bank, &cited.unit_id);
        let text = read.unwrap().unwrap();
        let target = match write {
            StaleWrite::Update => cited.unit_id.clone(),
            StaleWrite::Revise => format!("{}:v2", cited.unit_id),
            StaleWrite::Commit | StaleWrite::Correct => format!("{}-new", cited.unit_id),
        };
        let result = during_an_erasure(&store, &cited, || {
            write_stale(&store, &cited, write, &text, &target)
        });
        let content = store.inspect_content_ciphertext(&cited.bank, &target);
        assert_eq!(content.ok().flatten(), None, "{write:?}");
        let err = result.expect_err("the stale write is refused");
        assert!(is_unreadable_content(&err), "{write:?}: {err}");
    }
}

/// Store a unit whose only sources are `sources`, under a subject of its own;
/// `Revise` stores its first revision before `during` runs its second.
fn write_from(
    store: &PostgresStore,
    bank: &str,
    sources: &[String],
    write: StaleWrite,
    during: impl FnOnce(&(dyn Fn() -> Result<(), AmError> + Sync)) -> Result<(), AmError>,
) -> (String, Result<(), AmError>) {
    let unit_id = format!("hub-distill:{bank}:second");
    let cited: Vec<&str> = sources.iter().map(String::as_str).collect();
    let mut item = hub_item(bank, &unit_id, &unique("s-second"), "second", &cited);
    let mut unit = record(bank, &unit_id, "second", sources);
    if matches!(write, StaleWrite::Revise) {
        store.commit_distilled_unit(&item, &unit, "agent").unwrap();
        unit.revision = 2;
        unit.distilled_at = LATER.to_owned();
        item.id = format!("{unit_id}:v2");
        let result = during(&|| store.revise_distilled_unit(&unit, &item, "agent"));
        return (item.id, result);
    }
    let result = during(&|| store.commit_distilled_unit(&item, &unit, "agent"));
    (item.id, result)
}

fn assert_not_stored(
    store: &PostgresStore,
    bank: &str,
    (id, result): (String, Result<(), AmError>),
    case: &str,
) {
    let stored = store.get_memory_item(bank, &id).unwrap();
    assert!(stored.is_none(), "{case}: the erased text is stored");
    let err = result.expect_err("the write is refused");
    assert_eq!(err.code, ErrorCode::ErasedSubject, "{case}: {err}");
}

/// The source is a unit of a live subject. An erasure of another subject purges
/// it under its row lock alone, so no subject lock makes the write wait.
#[test]
fn a_unit_built_from_a_unit_being_purged_is_refused() {
    for write in [StaleWrite::Commit, StaleWrite::Revise] {
        let (_guard, store) = pg_store();
        let cited = cited_unit(&store);
        let sources = [cited.unit_id.clone()];
        let written = write_from(&store, &cited.bank, &sources, write, |call| {
            during_an_erasure(&store, &cited, call)
        });
        assert_not_stored(&store, &cited.bank, written, &format!("{write:?}"));
    }
}

/// An erasure purges the units it finds in no fixed order. A write that waits
/// for one source holds no other, so the erasure can go on to that one.
#[test]
fn a_write_that_waits_for_one_source_holds_no_other() {
    for (first, second) in [(0, 1), (1, 0)] {
        let (_guard, store) = pg_store();
        let (bank, subject) = (unique("b-two"), unique("s-two"));
        let sources = ["a", "b"].map(|name| {
            let item = semantic(&bank, &subject, name);
            store.create_memory_item(&item, "agent").unwrap();
            item.id
        });
        let mut other = connect();
        let mut tx = other.transaction().unwrap();
        let holder = session_of(&mut tx);
        let purge = "UPDATE items SET content_ciphertext = NULL WHERE id = $1";
        tx.execute(purge, &[&sources[first]]).unwrap();
        let written = write_from(&store, &bank, &sources, StaleWrite::Commit, |call| {
            std::thread::scope(|scope| {
                let writer = scope.spawn(call);
                let waited = is_waited_for(holder, || writer.is_finished());
                let purged = tx.execute(purge, &[&sources[second]]);
                tx.commit().unwrap();
                let result = writer.join().unwrap();
                assert!(waited, "the write did not wait");
                assert_eq!(purged.expect("the purge goes on"), 1);
                result
            })
        });
        assert_not_stored(&store, &bank, written, &format!("{first} then {second}"));
    }
}
