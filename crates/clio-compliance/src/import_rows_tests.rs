// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Test-only units owned by `import_rows.rs`: the derived id a cross-bank
//! restore writes into a carrier and its row, plus the existence caches
//! `preplan` keys on it, the key of a bank that takes a subject from a bundle,
//! and the bank whose erasure a restored belief meets.
//! Fixtures: `import_fixture.rs`; repro:
//! `import_rekey_tests.rs`. Never compiled into production builds.

use clio_store::{BankScopeStore, BatchWrite, HistoryStore, LocalDevKms, subject_bank_slot};
use clio_types::{Actor, Bank, ErrorCode, OpContext};

use super::{Planner, opaque_record};
use crate::bundle::{ExportContentMode, ExportEntities};
use crate::import::import;
use crate::import_fixture::{Harness, entry, write_bundle};

const SOURCE_BANK: &str = "exported-bank";

/// Every staged `Commit*` row as `(kind, carrier item id, row item_id)`, in
/// staging order: triples, then tasks, then failures.
fn staged_rows(planner: &Planner<'_>) -> Vec<(&'static str, String, String)> {
    planner
        .staged
        .iter()
        .filter_map(|write| match write {
            BatchWrite::CommitTriple { item, edge, .. } => {
                Some(("triple", item.id.clone(), edge.item_id.clone()))
            }
            BatchWrite::CommitTaskUpsert { item, record, .. } => {
                Some(("task", item.id.clone(), record.item_id.clone()))
            }
            BatchWrite::CommitFailureRecord { item, record, .. } => {
                Some(("failure", item.id.clone(), record.item_id.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn cross_bank_carriers_and_rows_stage_under_derived_ids() {
    let h = Harness::new();
    let entities = h.full_entities();
    let bundle = write_bundle(&entities, ExportContentMode::DsarPlaintext);
    let source_ctx = OpContext::new(Bank::new(SOURCE_BANK), Actor::Agent);
    import(&h.args(&source_ctx, h.policy(), bundle.path(), false, false, None))
        .expect("source-bank import succeeds");

    let value: serde_json::Value = serde_json::from_str(&bundle.text()).expect("bundle json");
    let parsed = crate::bundle::parse_bundle(&value).expect("bundle parses");
    let ctx = h.ctx();
    let args = h.args(&ctx, h.policy(), bundle.path(), true, false, None);
    let mut planner = Planner::new(&args, &parsed.envelope);
    planner.run().expect("planning succeeds");

    let suffix = format!("#{}", h.bank);
    let derived = |bundle_id: &str| format!("{bundle_id}{suffix}");
    let triple = &entities.triples[0];
    let task = &entities.tasks[0];
    let failure = &entities.failures[0];

    // `preplan` keyed its existence lookups on the written (derived) row ids.
    let caches = (&planner.edge_seen, &planner.failure_exists);
    assert_eq!(caches.0.len(), 1);
    assert!(caches.0.contains_key(&format!("{}{suffix}", triple.id)));
    assert!(caches.1.contains_key(&format!("{}{suffix}", failure.id)));

    let row = |kind: &'static str, item_id: &str| (kind, derived(item_id), derived(item_id));
    assert_eq!(
        staged_rows(&planner),
        vec![
            row("triple", &triple.item_id),
            row("task", &task.item_id),
            row("failure", &failure.item_id),
        ]
    );
}

/// A restored task version keeps its assistant. Its source memory moves to the
/// id the memory takes in this bank when the bundle carries it, and keeps its
/// id when the bundle does not.
#[test]
fn a_restored_task_version_keeps_its_origin() {
    let h = Harness::new();
    let mut entities = h.full_entities();
    let carried = entities.items[0].id.clone();
    for (bank, source, restored) in [
        ("bank-owns", carried.clone(), format!("{carried}#bank-owns")),
        (
            "bank-lacks",
            "not-in-bundle".to_owned(),
            "not-in-bundle".to_owned(),
        ),
    ] {
        // Set through JSON, which is the form a bundle holds.
        let mut record = serde_json::to_value(&entities.tasks[0]).expect("record");
        record["assistant"] = "writer".into();
        record["source_memory_id"] = source.into();
        entities.tasks[0] = serde_json::from_value(record).expect("record");
        let bundle = write_bundle(&entities, ExportContentMode::DsarPlaintext);
        let ctx = OpContext::new(Bank::new(bank), Actor::Agent);
        import(&h.args(&ctx, h.policy(), bundle.path(), false, false, None)).expect("import");

        let task = h.store.get_task(bank, &entities.tasks[0].task_id);
        let task = serde_json::to_value(task.expect("read")).expect("record");
        assert_eq!(task["assistant"], "writer", "{task}");
        assert_eq!(task["source_memory_id"], restored.as_str(), "{task}");
    }
}

/// Two banks import the same bundle, and each gets a key slot of its own for the
/// subject.
#[test]
fn each_bank_that_restores_a_subject_gets_a_slot_of_its_own() {
    let h = Harness::new();
    let bundle = write_bundle(&h.full_entities(), ExportContentMode::DsarPlaintext);
    for bank in ["bank-c", "bank-d"] {
        let ctx = OpContext::new(Bank::new(bank), Actor::Agent);
        import(&h.args(&ctx, h.policy(), bundle.path(), false, false, None)).expect("import");
    }
    let held = h.store.subject_bank_slots(&h.subject).expect("slots");
    let banks: Vec<&str> = held.iter().map(|held| held.bank_id.as_str()).collect();
    assert_eq!(banks, ["bank-c", "bank-d"]);
    assert_ne!(held[0].slot, held[1].slot);
    assert!(held.iter().all(|held| held.slot != h.subject));
}

/// A belief stored without a subject has one made from its text. A restore
/// moves it to the keyed form, except in the bank that erased the text form.
#[test]
fn a_belief_without_a_subject_restores_unless_its_own_bank_erased_it() {
    let h = Harness::new();
    let mut entities = h.belief_entities(vec![entry("2026-01-01", 0.7, "turn_1")]);
    let text = format!("belief:{}", entities.beliefs[0].proposition);
    entities.beliefs[0].subject_id.clone_from(&text);
    let bundle = write_bundle(&entities, ExportContentMode::DsarPlaintext);
    let kms = LocalDevKms::new();
    for (bank, marker) in [
        ("bank-erased", "'shredded', 't1'"),
        ("bank-live", "'active', NULL"),
    ] {
        let slot = subject_bank_slot(&kms, bank, &text).expect("slot");
        h.store
            .test_execute(&format!(
                "INSERT INTO subject_bank_keys
                   (bank_id, subject_id, slot, dek_ref, status, shredded_at, created_at)
                 VALUES ('{bank}', '{text}', '{slot}', 'unset', {marker}, 't0')"
            ))
            .expect("key row");
    }
    let restore = |bank: &str| {
        let ctx = OpContext::new(Bank::new(bank), Actor::Agent);
        import(&h.args(&ctx, h.policy(), bundle.path(), false, false, None))
    };
    let refused = restore("bank-erased").expect_err("the bank erased the subject");
    assert_eq!(refused.code, ErrorCode::ErasedSubject);
    restore("bank-live").expect("the other bank restores it");
}

/// The held belief decides what a later restore adds: nothing, the entries it
/// does not have, or nothing because another subject holds it.
#[test]
fn a_held_belief_gains_only_the_entries_it_does_not_have() {
    let h = Harness::new();
    let ctx = h.ctx();
    let restore = |entities: &ExportEntities| {
        let bundle = write_bundle(entities, ExportContentMode::DsarPlaintext);
        let args = h.args(&ctx, h.policy(), bundle.path(), false, false, None);
        let report = import(&args).expect("import");
        (report.would_create, report.would_skip, report.would_reject)
    };
    let first = vec![entry("2026-01-01", 0.7, "turn_1")];
    let mut later = first.clone();
    later.push(entry("2026-02-01", 0.8, "turn_2"));
    assert_eq!(restore(&h.belief_entities(first.clone())), (1, 0, 0));
    assert_eq!(restore(&h.belief_entities(first)), (0, 1, 0));
    let mut grown = h.belief_entities(later);
    assert_eq!(restore(&grown), (1, 0, 0));
    grown.beliefs[0].subject_id = "someone else".into();
    assert_eq!(restore(&grown), (0, 0, 1));
}

#[test]
fn rows_the_bank_already_holds_are_skipped() {
    let h = Harness::new();
    let ctx = h.ctx();
    let bundle = write_bundle(&h.full_entities(), ExportContentMode::DsarPlaintext);
    let restore = || import(&h.args(&ctx, h.policy(), bundle.path(), false, false, None));
    restore().expect("first import");
    let again = restore().expect("second import");
    assert_eq!(again.would_create, 0, "{again:?}");
}

#[test]
fn an_opaque_row_is_bound_to_the_restore_bank() {
    let row = Harness::new().opaque_entities().opaque_items.remove(0);
    let record = opaque_record(&row, "restore-bank");
    assert_eq!(record.bank_id, "restore-bank");
    assert_eq!(
        (record.id, record.subject_id, record.content_cipher),
        (row.id, row.subject_id, row.content_cipher)
    );
}
