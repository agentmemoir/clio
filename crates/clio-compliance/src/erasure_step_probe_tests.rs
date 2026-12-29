// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that the step probes read the key and
//! the tombstones of the bank an erasure ran for.
//!
//! ## Owns
//! - The probed state before and after a committed erasure
//!
//! ## Does not own
//! - The retry flow that consumes the state (`erasure_retry_tests`)
//!
//! ## Boundary
//!
//! Changes to what a retry probes should normally update tests here.
//!
//! Test-only. Never compiled into production builds.

use super::{ErasureStepStatus, probe_slot};
use crate::erase::erase_tests::item;
use crate::erase::{EraseArgs, EraseVecSink};
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{ComplianceStore, LocalDevKms, SqliteStore, Store, SubjectEraseSpec};
use clio_types::{Actor, Bank, OpContext};
use std::path::Path;
use std::sync::Arc;

#[test]
fn the_probes_follow_the_erasure_of_the_bank() {
    let salt: [u8; 16] = rand::random();
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).unwrap();
    let shared = on_shared_slot(&["bank", "other"], "subject");
    store.test_execute(&shared).unwrap();
    store
        .create_memory_item(&item("item", "bank", "subject"), "tester")
        .unwrap();
    let sink = EraseVecSink::default();
    let probe = |bank: &str| {
        probe_slot(&EraseArgs {
            store: &store,
            journal_path: Path::new("unused"),
            maint: None,
            ctx: &OpContext::new(Bank::new(bank), Actor::Harness),
            subject_id: "subject",
            legal_basis: "GDPR_ART_17",
            request_id: "request",
            reason_code: None,
            confirm: true,
            allow_unknown_subject: false,
            salt: &salt,
            timestamp: "2026-09-17T11:00:00Z",
            sink: &sink,
        })
        .unwrap()
    };
    let step = |key_destruction_done, committed| ErasureStepStatus {
        key_destruction_done,
        sql_work_done: committed,
        purge_names_subject: committed,
    };
    assert_eq!(probe("bank"), step(false, false));

    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: "bank",
            subject_id: "subject",
            request_id: "request",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-09-17T11:00:00Z",
            salt: &salt,
            slot: None,
            banks: None,
        })
        .unwrap();

    assert_eq!(probe("bank"), step(true, true));
    // The other bank uses the same key, and has no tombstone of its own.
    assert_eq!(probe("other"), step(true, false));
}
