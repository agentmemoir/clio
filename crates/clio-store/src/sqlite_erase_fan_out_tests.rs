// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the SQLite erasure fan-out: which banks the derived
//! purge visits, and that a bank holding only the subject's beliefs keeps its
//! persona context (it belongs to other subjects).
//!
//! ## Owns
//! - The fan-out bank set and the persona-purge scope assertions
//!
//! ## Does not own
//! - The per-bank purge SQL (`sqlite_erase_purge_tests`,
//!   `sqlite_erase_subject_copies_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::fan_out_banks;
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{
    local_kms, on_shared_slot, persona_with_context, seed, spec, unique,
};
use crate::migrate::IntoAmError;
use crate::persona_store::PersonaStore;
use crate::sqlite::SqliteStore;

#[test]
fn the_fan_out_lists_every_other_item_or_belief_bank_once() {
    let items = ["a".to_owned(), "b".to_owned()];
    let beliefs = ["b".to_owned(), "c".to_owned(), "req".to_owned()];
    assert_eq!(fan_out_banks("req", &items, &beliefs), ["a", "b", "c"]);
    assert_eq!(fan_out_banks("req", &[], &[]), Vec::<String>::new());
}

#[test]
fn a_bank_holding_only_the_subjects_belief_keeps_its_persona_context() {
    let s = SqliteStore::open_in_memory(local_kms()).expect("sqlite");
    let bank = unique("bank");
    let belief_bank = unique("bank-belief");
    let subject = unique("subj");
    s.test_execute(&on_shared_slot(&[&bank, &belief_bank], &subject))
        .expect("shared slot");
    seed(&s, &bank, &subject);
    let belief = unique("bel");
    s.create_belief(&mk_belief(&belief, &belief_bank, &subject), "agent")
        .expect("belief");
    s.put_stable_entry(&persona_with_context(&belief_bank), "tester")
        .expect("persona");

    s.erase_subject(&spec(&bank, &subject, &unique("req")))
        .expect("erase");

    let (live, tombstones): (i64, i64) = s
        .with_conn(|conn| {
            let live = conn
                .query_row(
                    "SELECT COUNT(*) FROM persona_stable_entries
                     WHERE bank_id = ?1 AND context_cipher IS NOT NULL",
                    rusqlite::params![belief_bank],
                    |r| r.get(0),
                )
                .am("persona count")?;
            let tombstones = conn
                .query_row(
                    "SELECT COUNT(*) FROM persona_erase_tombstones WHERE bank_id = ?1",
                    rusqlite::params![belief_bank],
                    |r| r.get(0),
                )
                .am("tombstone count")?;
            Ok((live, tombstones))
        })
        .expect("counts");
    assert_eq!(live, 1, "the persona context in the belief-only bank stays");
    assert_eq!(
        tombstones, 0,
        "the belief-only bank stays writable for persona"
    );
    assert!(
        s.get_belief(&belief_bank, &belief).expect("get").is_none(),
        "the belief itself goes"
    );
}
