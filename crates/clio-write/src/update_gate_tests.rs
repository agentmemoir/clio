// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that a discrete update's replacement
//! passes the admission gates and does not inherit the prior provenance.
//!
//! ## Owns
//! - Refused updates write nothing and leave the prior revision active
//! - Admitted updates carry their own score and no inherited source reference
//! - The superseded revision is left out of the replacement's neighbors
//!
//! ## Does not own
//! - Update routing and the supersession write (see `update_tests`)
//! - Scoring math (see `clio-admission`)
//!
//! ## Boundary
//!
//! Changes to what a discrete update must pass should normally update tests here.
//!
//! Keep this module focused on the replacement gate.

use crate::triple::TripleVecSink;
use crate::update::update_tests::{args, item, store, unique};
use crate::update::{ContinuousVecSink, UpdateOutcome, update};
use clio_admission::{SignalSource, VecSink, candidate_text};
use clio_store::Store;
use clio_types::{Actor, AmError, Bank, ErrorCode, MemoryItem, OpContext, UpdateRule};

/// A bank sample that already holds the candidate's exact text.
#[derive(Debug)]
struct HoldsCandidate;

impl SignalSource for HoldsCandidate {
    fn neighbor_texts(&self, item: &MemoryItem) -> Result<Vec<String>, AmError> {
        Ok(vec![candidate_text(item)])
    }
}

const NEW_VALUE: &str = "Alice moved to Lyon in March and works at the observatory";

#[test]
fn a_refused_update_writes_nothing_and_keeps_the_prior_revision() {
    let s = store();
    let bank = unique("b-gate-refused");
    s.create_memory_item(&item("i1", &bank), "agent").unwrap();
    let ctx = OpContext::new(Bank::new(&bank), Actor::Agent);
    let (cont, triple) = (ContinuousVecSink::default(), TripleVecSink::default());
    let mut a = args(
        &s,
        &ctx,
        "i1",
        NEW_VALUE,
        UpdateRule::Discrete,
        &cont,
        &triple,
    );
    a.admission.signal_source = &HoldsCandidate;
    let err = update(&a).expect_err("an exact duplicate is refused");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
    assert!(err.message.contains("admission"), "{}", err.message);
    let prior = s.get_memory_item(&bank, "i1").unwrap().unwrap();
    assert_eq!(prior.tx_until, None, "the prior revision stays active");
    assert!(
        s.get_memory_item(&bank, "itm-update-replacement")
            .unwrap()
            .is_none(),
        "no replacement was written"
    );
    assert!(triple.events().is_empty(), "no supersession was reported");
}

#[test]
fn an_admitted_update_carries_its_own_score_and_no_inherited_source() {
    let s = store();
    let bank = unique("b-gate-admitted");
    let mut prior = item("i1", &bank);
    prior.source_ref = Some("turn-verified".into());
    s.create_memory_item(&prior, "agent").unwrap();
    let ctx = OpContext::new(Bank::new(&bank), Actor::Agent);
    let (cont, triple) = (ContinuousVecSink::default(), TripleVecSink::default());
    let a = args(
        &s,
        &ctx,
        "i1",
        NEW_VALUE,
        UpdateRule::Discrete,
        &cont,
        &triple,
    );
    let UpdateOutcome::Discrete(out) = update(&a).expect("admitted") else {
        panic!("discrete update must not EMA");
    };
    let id = out.replacement_id.expect("a replacement is minted");
    let stored = s.get_memory_item(&bank, &id).unwrap().unwrap();
    assert_eq!(
        stored.source_ref, None,
        "new text does not cite the old source"
    );
    assert!(
        stored.admission_score.is_some(),
        "the replacement earned a score"
    );
}

#[test]
fn the_superseded_text_does_not_count_against_the_replacement() {
    let prior = item("i1", "b");
    let mut replacement = item("i2", "b");
    replacement.gist = Some(NEW_VALUE.into());
    let source = super::WithoutPrior {
        inner: &HoldsCandidate,
        prior_text: candidate_text(&prior),
    };
    let neighbors = source.neighbor_texts(&replacement).unwrap();
    assert_eq!(neighbors, vec![candidate_text(&replacement)]);
    let only_prior = super::WithoutPrior {
        inner: &HoldsCandidate,
        prior_text: candidate_text(&replacement),
    };
    assert_eq!(
        only_prior.neighbor_texts(&replacement).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn an_item_with_no_taxonomy_is_refused() {
    let mut prior = item("i1", "b");
    prior.episodic_type = None;
    let ctx = OpContext::new(Bank::new("b"), Actor::Agent);
    let err = super::admit_replacement(
        &crate::update::update_tests::gate(),
        &ctx,
        "2024-06-01T00:00:00Z",
        &prior,
        &prior,
        &mut |_| Ok(()),
    )
    .expect_err("no candidate");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
}

/// An acceptance is reported only for a revision that was written.
#[test]
fn a_failed_write_reports_no_acceptance() {
    let s = store();
    let bank = unique("b-gate-superseded");
    s.create_memory_item(&item("i1", &bank), "agent").unwrap();
    let ctx = OpContext::new(Bank::new(&bank), Actor::Agent);
    let (cont, triple) = (ContinuousVecSink::default(), TripleVecSink::default());
    let rule = UpdateRule::Discrete;
    update(&args(&s, &ctx, "i1", NEW_VALUE, rule, &cont, &triple)).expect("first update");
    let sink: &'static VecSink = Box::leak(Box::default());
    let mut again = args(&s, &ctx, "i1", NEW_VALUE, rule, &cont, &triple);
    again.new_item_id = "itm-second";
    again.admission.sink = sink;

    update(&again).expect_err("the target is already superseded");

    assert!(sink.events().is_empty(), "{:?}", sink.events());
}
