// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that one erasure request has one set
//! of ledger rows in each bank, on both backends.
//!
//! ## Owns
//! - Ids that differ for each bank and request
//! - A repeat that adds no row, also over rows an earlier build named
//!
//! ## Does not own
//! - The rest of an erasure under one slot (`sqlite_erase_slot_tests`)
//! - The Postgres run of these scenarios (`postgres_erase/slot_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a ledger row collides with another bank's, or repeats.
//!
//! Test-only. Never compiled into production builds.

use super::{audit_id, tombstone_id};
use crate::erase_test_support::{local_kms, spec, unique};
use crate::sqlite::SqliteStore;
use crate::sqlite_erase_slot::sqlite_erase_slot_fixtures::{EraseStore, Open};
use crate::subject_slot::subject_slot_fixtures::{give_own_key, semantic};
use std::collections::BTreeSet;

const TOMBSTONES: &str = "SELECT id FROM compliance_tombstones WHERE bank_id = $1 ORDER BY id";
const AUDITS: &str = "SELECT id FROM audit_events
     WHERE bank_id = $1 AND operation = 'compliance_erase' ORDER BY id";

#[test]
fn no_two_banks_and_requests_share_an_id() {
    let scopes = [("a", "b:c"), ("a:b", "c"), ("a", "b"), ("b", "a")];
    let ids: BTreeSet<String> = scopes
        .iter()
        .flat_map(|(bank, request)| {
            [
                tombstone_id(bank, request, "hash", None),
                tombstone_id(bank, request, "subject", Some("hash")),
                audit_id(bank, request, "hash"),
            ]
        })
        .collect();
    assert_eq!(ids.len(), 3 * scopes.len(), "{ids:?}");
}

/// Two banks erase one subject under one request id. One bank has an item, the
/// others only a key, so the subject row is met as well as the item row.
pub(crate) fn one_ledger_for_each_bank<S: EraseStore>(open: Open<'_, S>) {
    let store = open(local_kms());
    let subject = unique("subject");
    let banks = ["bank-item", "bank-key-a", "bank-key-b"];
    for bank in banks {
        let slot = give_own_key(&store, bank, &subject);
        store.keys().ensure_dek(&slot).unwrap();
    }
    store
        .create_memory_item(&semantic(banks[0], &subject, "item"), "agent")
        .unwrap();

    for bank in banks {
        store
            .erase_subject(&spec(bank, &subject, "request"))
            .unwrap();
    }

    for bank in banks {
        assert_eq!(store.strings(TOMBSTONES, bank).len(), 1, "{bank}");
        assert_eq!(store.strings(AUDITS, bank).len(), 1, "{bank}");
    }
}

/// The rows an earlier build left are the whole ledger of that request: a repeat
/// adds none beside them.
pub(crate) fn a_repeat_over_an_earlier_ledger<S: EraseStore>(open: Open<'_, S>) {
    for items in [0, 2] {
        let store = open(local_kms());
        let (bank, subject) = ("bank-a", unique("subject"));
        let slot = give_own_key(&store, bank, &subject);
        store.keys().ensure_dek(&slot).unwrap();
        for item in 0..items {
            let item = semantic(bank, &subject, &format!("item-{item}"));
            store.create_memory_item(&item, "agent").unwrap();
        }
        let done = store.erase_subject(&spec(bank, &subject, "done")).unwrap();
        assert_eq!(done.tombstones_written, items.max(1));
        store.sql(
            "INSERT INTO compliance_tombstones (id, bank_id, request_id, legal_basis,
               subject_hash, item_id_hash, category, reason_code, deleted_at)
             SELECT 'ct-request-' || COALESCE(item_id_hash, 'subject'), bank_id, 'request',
               legal_basis, subject_hash, item_id_hash, category, reason_code, deleted_at
             FROM compliance_tombstones",
        );
        store.sql(&format!(
            "INSERT INTO audit_events (id, bank_id, operation, item_id, actor, detail_json,
               created_at)
             SELECT 'ct-audit-request-{}', bank_id, operation, item_id, actor, detail_json,
               created_at
             FROM audit_events WHERE operation = 'compliance_erase'",
            done.subject_hash
        ));
        let rows = [TOMBSTONES, AUDITS].map(|query| store.strings(query, bank));
        assert_eq!(rows[1].len(), 2, "{rows:?}");

        let repeat = store
            .erase_subject(&spec(bank, &subject, "request"))
            .unwrap();

        assert_eq!(repeat.tombstones_written, 0);
        assert_eq!(repeat.item_ids, done.item_ids);
        let after = [TOMBSTONES, AUDITS].map(|query| store.strings(query, bank));
        assert_eq!(after, rows, "{items} items");
    }
}

#[test]
fn each_bank_of_one_request_has_its_own_ledger() {
    one_ledger_for_each_bank(&|kms| SqliteStore::open_in_memory(kms).unwrap());
}

#[test]
fn a_repeat_over_a_ledger_of_an_earlier_build_adds_no_row() {
    a_repeat_over_an_earlier_ledger(&|kms| SqliteStore::open_in_memory(kms).unwrap());
}
