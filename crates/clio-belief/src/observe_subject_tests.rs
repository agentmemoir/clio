// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//! Data-subject and telemetry-content tests for `belief_observe`.

use crate::observe::belief_observe;
use crate::observe::observe_tests::{EmptySignals, args, failing_env, passing_env, setup};
use clio_admission::AdmissionPolicy;
use clio_store::BeliefStore;
use clio_types::ErrorCode;

#[test]
fn another_subject_cannot_append_to_a_held_proposition() {
    let setup = setup();
    let env = passing_env();
    let observe = |subject| {
        let mut a = args(
            &setup,
            AdmissionPolicy::new(&env),
            "user likes coffee",
            0.4,
            "user_stated",
            None,
        );
        a.subject_id = subject;
        belief_observe(&setup.store, &EmptySignals, &a)
    };
    observe("alice").unwrap();
    let err = observe("bob").expect_err("a second subject is refused");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    let beliefs = setup.store.list_beliefs(setup.ctx.bank.as_str()).unwrap();
    assert_eq!(
        beliefs[0].confidence_history.len(),
        1,
        "nothing was written"
    );
}

#[test]
fn a_blank_subject_is_refused_before_any_write() {
    let setup = setup();
    let env = passing_env();
    let mut a = args(
        &setup,
        AdmissionPolicy::new(&env),
        "user likes coffee",
        0.4,
        "user_stated",
        None,
    );
    a.subject_id = " \t ";
    let err = belief_observe(&setup.store, &EmptySignals, &a).expect_err("blank subject");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    let beliefs = setup.store.list_beliefs(setup.ctx.bank.as_str()).unwrap();
    assert_eq!(beliefs.len(), 0);
}

#[test]
fn a_serialized_belief_event_holds_no_proposition_text() {
    let setup = setup();
    let env = passing_env();
    let a = args(
        &setup,
        AdmissionPolicy::new(&env),
        "user likes coffee",
        0.4,
        "user_stated",
        None,
    );
    belief_observe(&setup.store, &EmptySignals, &a).unwrap();
    let line = serde_json::to_string(&setup.sink.events()[0]).unwrap();
    assert!(!line.contains("coffee"), "{line}");
}

#[test]
fn a_blank_subject_is_refused_before_admission_or_telemetry() {
    let setup = setup();
    // Admission rejects every create here, so a blank subject that got past
    // the subject check would return `Ok(Rejected)` and emit telemetry.
    let env = failing_env();
    let mut a = args(
        &setup,
        AdmissionPolicy::new(&env),
        "user likes coffee",
        0.4,
        "user_stated",
        None,
    );
    a.subject_id = " \t ";
    let err = belief_observe(&setup.store, &EmptySignals, &a).expect_err("blank subject");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.message, "subject_id is required");
    assert!(
        setup.sink.events().is_empty(),
        "a refused subject emits no telemetry"
    );
}
