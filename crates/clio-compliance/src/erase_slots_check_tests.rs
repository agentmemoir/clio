// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving what one erasure leaves alone, on both
//! backends: the journal when the store refuses or finds nothing, and the persona
//! context of other banks when it does not.
//!
//! ## Owns
//! - A key store without a key that a live row records, for each kind of slot
//! - A subject the request bank does not hold, unknown or of another bank
//! - The persona context of each bank of a request, by what the bank holds
//!
//! ## Does not own
//! - The fixture and the run over several slots (`erase_slots_tests`)
//! - A holder that was not confirmed (`erase_slots_reach_tests`)
//!
//! ## Boundary
//!
//! Tests here break when an erasure that destroys no key records a denial, or when
//! one takes content that belongs to other subjects.
//!
//! Test-only. Never compiled into production builds.

use super::*;
use clio_store::{BeliefStore, PersonaStore};
use clio_types::{BeliefObject, ConfidenceEntry, PersonaStableEntry, SourceType};

const AS_OF: &str = "2026-06-01T00:00:00Z";

/// A store whose key row is live and whose key is in another key store, as after
/// a call with the wrong key file. The erasure is refused with no denial, and the
/// same request ends with the right key store.
fn a_key_in_another_store<S: Backend>(case: &Case<S>) {
    let own = subject_bank_slot(kms().as_ref(), "bank-a", &case.subject).unwrap();
    let rows = [
        (
            &case.subject,
            format!(
                "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, store_format)
                 VALUES ('{}', 'elsewhere', 'active', 't0', 2)",
                case.subject
            ),
        ),
        (
            &own,
            format!(
                "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
                 VALUES ('bank-a', '{}', '{own}', 'elsewhere', 't0')",
                case.subject
            ),
        ),
    ];
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    let run = || erase_request(&case.args(&journal, &ctx, &sink));
    for (missing, row) in rows {
        case.store.sql(&row);
        let refused = run().unwrap_err();
        assert_eq!(refused.code, ErrorCode::Forbidden, "{missing}");
        assert_eq!(case.denied(), Vec::new(), "{missing}");
        assert!(!kms().dek_destroyed(missing).unwrap());
        kms().ensure_dek(missing).unwrap();
    }
    assert_eq!(run().unwrap().status, "COMPLETED");
    assert_eq!(case.denied(), [None, Some("bank-a".to_owned())]);
}

/// An erasure that finds nothing in the request bank, for an unknown subject and
/// for one that bank-b holds: under its own slot (`own`), or as a relayed copy
/// alone. The journal keeps its bytes, the two answers do not differ, and bank-b
/// still takes a write of the subject and erases it.
fn nothing_found<S: Backend>(case: &Case<S>, own: bool) {
    let ctx = OpContext::new(Bank::new("bank-a"), Actor::Harness);
    let (journal, sink) = (case.journal(), EraseVecSink::default());
    crate::erasure_journal::record_denial(&journal, "another-subject", None, &["bank-a".into()])
        .unwrap();
    let before = std::fs::read_to_string(&journal).unwrap();
    if own {
        case.own_slots(["bank-b"]);
    }
    let copy = serde_json::json!({
        "entity_kind": "item", "entity_id": "relayed", "op": "upsert",
        "content": {"mode": "plain", "data": {"subject_id": case.subject}},
    });
    case.store.sql(&format!(
        "INSERT INTO sync_dead_letter
           (sync_mutation_id, bank_id, reason_code, detail, envelope_json, first_seen)
         VALUES ('relayed', 'bank-b', 'reject', 'd', '{copy}', 't0')"
    ));

    let held = erase_request(&case.args(&journal, &ctx, &sink)).unwrap_err();
    let unknown = erase_request(&EraseArgs {
        subject_id: "nobody",
        ..case.args(&journal, &ctx, &sink)
    })
    .unwrap_err();

    assert_eq!(held.code, ErrorCode::NotFound);
    assert_eq!(unknown.code, held.code);
    assert_eq!(
        unknown.message,
        held.message.replace(&case.subject, "nobody")
    );
    if !own {
        // The confirmed request of a caller that reaches both banks.
        case.confirm(&["bank-a", "bank-b"]);
        let confirmed = case.erase(&["bank-a", "bank-b"], &sink).unwrap_err();
        assert_eq!(confirmed, held);
    }
    assert_eq!(std::fs::read_to_string(&journal).unwrap(), before);

    case.write("bank-b").unwrap();
    let ctx = OpContext::new(Bank::new("bank-b"), Actor::Harness);
    let erased = erase_request(&case.args(&journal, &ctx, &sink)).unwrap();
    assert_eq!(erased.status, "COMPLETED");
    assert_ne!(std::fs::read_to_string(&journal).unwrap(), before);
}

/// What a bank holds of the subject.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Holds {
    Belief,
    Item,
    KeyRow,
}

fn persona(bank: &str, key: &str) -> PersonaStableEntry {
    PersonaStableEntry {
        bank_id: bank.into(),
        key: key.into(),
        value: "value".into(),
        confidence: Some(0.9),
        source: "explicit".into(),
        source_ref: Some("turn_1".into()),
        context: Some("the context of another subject".into()),
        admission_score: 0.5,
        as_of: AS_OF.into(),
        valid_until: None,
    }
}

fn belief(bank: &str, subject: &str) -> BeliefObject {
    let said = ConfidenceEntry::new(AS_OF, 0.4, "turn_1", SourceType::AgentInferred).unwrap();
    BeliefObject {
        id: unique("belief"),
        bank_id: bank.into(),
        subject_id: subject.into(),
        proposition: "likes tea".into(),
        context: None,
        context_as_of: None,
        confidence_history: vec![said],
        created_at: AS_OF.into(),
        updated_at: AS_OF.into(),
    }
}

/// A request from bank-a erases every slot. The persona context of bank-a goes,
/// although bank-a holds a key row alone. Bank-b loses its own only when it holds
/// an item, whether it has a slot of its own (`own`) or is on the shared slot.
fn persona_context<S: Backend + BeliefStore + PersonaStore>(case: &Case<S>, own: bool, b: Holds) {
    let banks = ["bank-a", "bank-b"];
    case.own_slots(["bank-a"]);
    if own {
        case.own_slots(["bank-b"]);
    }
    match b {
        Holds::KeyRow => {}
        Holds::Item => drop(case.write("bank-b").unwrap()),
        Holds::Belief => {
            let held = belief("bank-b", &case.subject);
            case.store.create_belief(&held, "tester").unwrap();
        }
    }
    let write = |bank: &str, key: &str| case.store.put_stable_entry(&persona(bank, key), "tester");
    for bank in banks {
        write(bank, "before").unwrap();
    }
    case.confirm(&banks);

    let outcome = case.erase(&banks, &EraseVecSink::default()).unwrap();

    let taken = b == Holds::Item;
    let context = format!("own slot: {own}, bank-b holds: {b:?}");
    assert_eq!(outcome.status, "COMPLETED", "{context}");
    assert_eq!(
        outcome.persona_context_rows_purged,
        1 + usize::from(taken),
        "{context}"
    );
    assert_eq!(write("bank-b", "after").is_err(), taken, "{context}");
    let refused = write("bank-a", "after").unwrap_err();
    assert_eq!(refused.code, ErrorCode::ErasedSubject, "{context}");
}

const PERSONA_CASES: [(bool, Holds); 5] = [
    (true, Holds::Belief),
    (true, Holds::KeyRow),
    (true, Holds::Item),
    (false, Holds::Belief),
    (false, Holds::Item),
];

#[test]
fn a_key_in_another_store_refuses_the_erasure_before_a_denial() {
    on_sqlite(a_key_in_another_store);
}

#[test]
fn postgres_a_key_in_another_store_refuses_the_erasure_before_a_denial() {
    on_postgres(a_key_in_another_store);
}

#[test]
fn an_erasure_that_finds_nothing_leaves_the_journal_unchanged() {
    for own in [false, true] {
        on_sqlite(|case| nothing_found(case, own));
    }
}

#[test]
fn postgres_an_erasure_that_finds_nothing_leaves_the_journal_unchanged() {
    for own in [false, true] {
        on_postgres(|case| nothing_found(case, own));
    }
}

#[test]
fn a_bank_without_an_item_keeps_its_persona_context() {
    for (own, holds) in PERSONA_CASES {
        on_sqlite(|case| persona_context(case, own, holds));
    }
}

#[test]
fn postgres_a_bank_without_an_item_keeps_its_persona_context() {
    for (own, holds) in PERSONA_CASES {
        on_postgres(|case| persona_context(case, own, holds));
    }
}
