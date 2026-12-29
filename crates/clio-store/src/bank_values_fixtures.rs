// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the proof, on either backend, that an erasure
//! takes the stored values of a bank that name no subject: the persona rows and
//! the continuous attribute rows.
//!
//! ## Owns
//! - A bank with one row of each kind, written through the store calls that
//!   production uses
//! - What an erasure leaves of those rows, and of the audit rows about them
//! - The erasure of a bank that holds no other content
//! - Which audit rows accept the rewrite of their values
//!
//! ## Does not own
//! - The sync copies of persona rows (`sqlite_erase_purge`, `postgres_erase`)
//! - The free-text notes in audit rows (`erase_notes_fixtures`)
//!
//! ## Boundary
//!
//! A new table of values that name no subject should normally add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::compliance_store::ComplianceStore;
use crate::continuous::ContinuousStore;
use crate::erase_test_support::{memory_item, on_shared_slot, spec, unique};
use crate::erasure_plan::{DeniedSlot, FoundContent};
use crate::persona_store::PersonaStore;
use crate::store::Store;
use clio_types::{
    AmError, AttributeSchema, ErrorCode, PersonaPreference, PersonaStableEntry, UpdateRule,
};

const AT: &str = "2026-06-01T00:00:00Z";
const ATTRIBUTE: &str = "affinity";

/// The tables that hold the values of a bank.
pub(crate) const VALUE_TABLES: [&str; 4] = [
    "persona_stable_entries",
    "persona_preferences",
    "continuous_state",
    "continuous_observations",
];

/// The store calls the cases use, and two reads each backend answers in SQL.
pub(crate) trait ValuesStore:
    Store + PersonaStore + ContinuousStore + ComplianceStore
{
    /// How many rows of `table` belong to `bank`.
    fn rows_in(&self, table: &str, bank: &str) -> i64;
    /// Every table with a column that holds `text`.
    fn tables_with(&self, text: &str) -> Vec<String>;
    /// Run one statement and return how many rows it changed.
    fn change(&self, statement: &str) -> Result<u64, AmError>;
    /// `detail_json` as the erasure rewrites it in the audit row of an observation.
    fn detail_without_values() -> String;
}

fn put_stable(store: &impl ValuesStore, bank: &str, source: &str) -> Result<(), ErrorCode> {
    let entry = PersonaStableEntry {
        bank_id: bank.into(),
        key: "tone".into(),
        value: "a stored value".into(),
        confidence: Some(0.9),
        source: "explicit".into(),
        source_ref: Some(source.into()),
        context: None,
        admission_score: 0.5,
        as_of: AT.into(),
        valid_until: None,
    };
    store.put_stable_entry(&entry, "agent").map_err(|e| e.code)
}

fn put_preference(store: &impl ValuesStore, bank: &str, value: f64, source: &str) {
    let preference = PersonaPreference {
        bank_id: bank.into(),
        key: ATTRIBUTE.into(),
        value,
        trend: 0.0,
        confidence: Some(0.8),
        source: "explicit".into(),
        source_ref: Some(source.into()),
        context: None,
        admission_score: 0.5,
        as_of: AT.into(),
    };
    store
        .put_preference_state(&preference, "agent")
        .expect("preference");
}

fn observe(store: &impl ValuesStore, bank: &str, value: f64, reason: Option<&str>) {
    let schema = AttributeSchema {
        bank_id: bank.into(),
        attr_key: ATTRIBUTE.into(),
        update_rule: UpdateRule::Continuous,
        alpha: Some(0.5),
        trend_window: Some(3),
        bounds_lo: None,
        bounds_hi: None,
        clamp_values: false,
        created_at: AT.into(),
        updated_at: None,
    };
    store
        .put_attribute_schema(&schema, "agent")
        .expect("attribute schema");
    store
        .observe_continuous_with_reason(bank, ATTRIBUTE, value, AT, "agent", reason)
        .expect("observation");
}

/// Store `value` in each of [`VALUE_TABLES`] and in the audit rows of two observations.
fn seed_values(store: &impl ValuesStore, bank: &str, value: f64, source: &str) {
    put_stable(store, bank, source).expect("stable entry");
    put_preference(store, bank, value, source);
    observe(store, bank, value, None);
    observe(store, bank, value, Some(source));
}

fn erase(store: &impl ValuesStore, bank: &str, subject: &str) {
    store
        .erase_subject(&spec(bank, subject, &unique("req")))
        .expect("erase");
}

/// The values and their source go from every table of the bank, and another bank
/// keeps its own. The declaration of the attribute stays, so later observations are
/// accepted. A later persona write is refused.
pub(crate) fn an_erasure_takes_the_values_of_the_bank(store: &impl ValuesStore) {
    let [bank, other, subject] = ["bank", "other", "subject"].map(unique);
    let [source, other_source] = ["source", "kept"].map(unique);
    for (bank, value, source) in [(&bank, 0.73125, &source), (&other, 0.40625, &other_source)] {
        store
            .create_memory_item(
                &memory_item(bank, &unique("item"), &subject_of(bank, &subject)),
                "agent",
            )
            .expect("item");
        seed_values(store, bank, value, source);
    }
    let held = [
        "audit_events",
        "continuous_observations",
        "continuous_state",
        "persona_preferences",
    ];
    assert_eq!(store.tables_with("0.73125"), held);
    assert_eq!(store.tables_with("0.40625"), held);

    erase(store, &bank, &subject_of(&bank, &subject));

    for table in VALUE_TABLES {
        assert_eq!(store.rows_in(table, &bank), 0, "{table}");
        assert!(store.rows_in(table, &other) > 0, "{table} of another bank");
    }
    assert_eq!(store.tables_with("0.73125"), [""; 0]);
    assert_eq!(store.tables_with(&source), [""; 0]);
    assert_eq!(store.tables_with("0.40625"), held);
    assert_eq!(store.rows_in("attribute_schemas", &bank), 1);
    observe(store, &bank, 0.25, None);
    assert_eq!(store.rows_in("continuous_observations", &bank), 1);
    assert_eq!(
        put_stable(store, &bank, "later"),
        Err(ErrorCode::ErasedSubject)
    );
}

fn subject_of(bank: &str, subject: &str) -> String {
    format!("{subject}-{bank}")
}

/// Each kind of row alone is content an erasure finds when the caller allows an unknown
/// subject, and it leaves nothing for a second one.
pub(crate) fn an_erasure_finds_a_bank_that_holds_only_values(store: &impl ValuesStore) {
    let seeds: [fn(&_, &str); 3] = [
        |store, bank| put_stable(store, bank, "source").expect("stable entry"),
        |store, bank| put_preference(store, bank, 0.5, "source"),
        |store, bank| observe(store, bank, 0.5, None),
    ];
    for (at, seed) in seeds.into_iter().enumerate() {
        let [bank, subject] = ["values-only", "subject"].map(unique);
        seed(store, &bank);
        let kept = store.check_found(&bank, &subject, &bank, false).unwrap();
        let nothing = FoundContent {
            nothing: true,
            values_kept: true,
            ..FoundContent::default()
        };
        assert_eq!(kept, nothing, "seed {at}");
        let taken = store.check_found(&bank, &subject, &bank, true).unwrap();
        let banks = vec![bank.clone()];
        assert_eq!(
            (taken.nothing, taken.value_banks),
            (false, banks),
            "seed {at}"
        );
        erase(store, &bank, &subject);
        for table in VALUE_TABLES {
            assert_eq!(store.rows_in(table, &bank), 0, "seed {at}: {table}");
        }
    }
}

/// The banks that lose their values are the ones the caller decided: a bank that
/// starts to hold the subject after the decision loses the item and keeps its values.
pub(crate) fn an_erasure_takes_the_values_of_the_decided_banks(store: &impl ValuesStore) {
    let [bank, late, subject] = ["decided", "late", "subject"].map(unique);
    let hold = |bank: &str| {
        for statement in on_shared_slot(&[bank], &subject).split_terminator(';') {
            store.change(statement).expect("shared slot");
        }
        let item = memory_item(bank, &unique("item"), &subject);
        store.create_memory_item(&item, "agent").expect("item");
    };
    for bank in [&bank, &late] {
        seed_values(store, bank, 0.5, "source");
    }
    hold(&bank);
    let found = store.check_found(&bank, &subject, &bank, false).unwrap();
    assert_eq!(found.value_banks, [bank.as_str()]);
    hold(&late);

    let mut denied = spec(&bank, &subject, "request");
    denied.slot = Some(DeniedSlot {
        slot: &subject,
        value_banks: &found.value_banks,
    });
    let outcome = store.erase_subject(&denied).expect("erase");

    assert_eq!(outcome.item_ids.len(), 2, "the item of each bank goes");
    for table in VALUE_TABLES {
        assert_eq!(store.rows_in(table, &bank), 0, "{table}");
        assert!(store.rows_in(table, &late) > 0, "{table} of the late bank");
    }
    put_stable(store, &late, "later").expect("the late bank stays writable");
}

/// The audit trigger accepts the rewrite of the values in the row of an observation
/// alone, and only when nothing else in the row changes.
pub(crate) fn the_values_leave_only_the_rows_of_observations<S: ValuesStore>(store: &S) {
    let bank = unique("rewrite");
    observe(store, &bank, 0.5, None);
    for (id, operation, item) in [
        ("put", "persona_put", "NULL"),
        ("item", "correct", "'item'"),
    ] {
        let row = format!(
            "INSERT INTO audit_events (id, bank_id, operation, item_id, actor, detail_json, created_at)
             VALUES ('{bank}-{id}', '{bank}', '{operation}', {item}, 'agent',
                     '{{\"observed_value\":0.5}}', '{AT}')"
        );
        assert_eq!(store.change(&row).expect("audit row"), 1);
    }
    let rewrite = |more: &str, rows: &str| {
        let detail = S::detail_without_values();
        store.change(&format!(
            "UPDATE audit_events SET detail_json = {detail}{more} WHERE bank_id = '{bank}' AND {rows}"
        ))
    };
    for (more, rows) in [
        ("", "operation = 'persona_put'"),
        ("", "operation = 'correct'"),
        (", actor = 'other'", "operation = 'continuous_observe'"),
        (", created_at = ''", "operation = 'continuous_observe'"),
    ] {
        let refused = rewrite(more, rows).expect_err(rows);
        assert!(refused.message.contains("append-only"), "{refused:?}");
    }
    assert_eq!(
        rewrite("", "operation = 'continuous_observe'").expect("rewrite"),
        1
    );
}
