// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the test that a group of banks and subjects
//! gets the slots each pair gets on its own.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::LiveSlots;
use crate::migrate::IntoAmError;
use crate::postgres_subject_slot::live_subject_slot_postgres;
use crate::postgres_subject_slot::postgres_subject_slot_tests::on_postgres;
use crate::subject_slot::subject_slot_fixtures::{
    SlotStore, give_own_key, shred_own_key, shred_shared_key,
};
use crate::test_unique::unique;
use clio_types::ErrorCode;

#[test]
fn postgres_a_group_gets_the_slot_each_pair_gets_alone() {
    on_postgres(|open| {
        let store = open();
        let banks = ["b-group-a", "b-group-b"].map(unique);
        let subjects = ["none", "live", "gone", "own", "own-gone", "own-over-gone"].map(unique);
        let [_, live, gone, own, own_gone, own_over_gone] = &subjects;
        store.record_key(&banks[0], live, "dek").unwrap();
        // Only the first bank has key rows of its own.
        for subject in [own, own_gone, own_over_gone] {
            give_own_key(&store, &banks[0], subject);
        }
        shred_own_key(&store, &banks[0], own_gone);
        shred_shared_key(&store, gone);
        shred_shared_key(&store, own_over_gone);

        let pairs = banks
            .iter()
            .flat_map(|bank| subjects.iter().map(move |s| (bank.as_str(), s.as_str())))
            .collect();
        let refused = store
            .with_client(|client| {
                let mut tx = client.transaction().am("test begin")?;
                let slots = LiveSlots::lock(&mut tx, &pairs)?;
                let mut refused = Vec::new();
                for (bank, subject) in &pairs {
                    let alone = live_subject_slot_postgres(&mut tx, bank, subject);
                    let code = alone.as_ref().err().map(|e| e.code);
                    let grouped = slots.of(bank, subject);
                    assert_eq!(grouped.as_ref().err().map(|e| e.code), code, "{subject}");
                    assert_eq!(grouped.ok(), alone.ok(), "{bank} {subject}");
                    if code == Some(ErrorCode::ErasedSubject) {
                        refused.push((*bank, *subject));
                    }
                }
                let unread = slots.of("b-group-unread", live).unwrap_err();
                assert_eq!(unread.code, ErrorCode::Internal);
                Ok(refused)
            })
            .unwrap();
        let [first, second] = banks.each_ref().map(String::as_str);
        let mut expected = [
            (first, own_gone.as_str()),
            (first, gone),
            (second, gone),
            (second, own_over_gone),
        ];
        expected.sort_unstable();
        assert_eq!(refused, expected);
    });
}
