// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of a replayed generated belief
//! subject: it lands keyed, and an erasure of either form refuses it.

use super::admit_subject;
use crate::apply_fixtures::fixture;
use clio_store::DekProvider;
use clio_types::{BeliefObject, ConfidenceEntry, SourceType};

fn replayed() -> BeliefObject {
    BeliefObject {
        id: "bel-b-1".into(),
        bank_id: "b-rec".into(),
        subject_id: "belief:user prefers terse replies".into(),
        proposition: "user prefers terse replies".into(),
        context: None,
        context_as_of: None,
        confidence_history: vec![
            ConfidenceEntry::new("2026-01-01", 0.6, "ev-1", SourceType::UserStated).expect("entry"),
        ],
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn a_replayed_generated_subject_lands_keyed() {
    let (store, _kms) = fixture();
    let mut belief = replayed();
    assert!(admit_subject(store.as_ref(), &mut belief).unwrap());
    assert_eq!(belief.subject_id, "belief:bel-b-1");
}

#[test]
fn an_erasure_of_either_form_refuses_the_replay() {
    for erased in [replayed().subject_id, "belief:bel-b-1".to_owned()] {
        let (store, kms) = fixture();
        kms.ensure_dek(&erased).unwrap();
        kms.destroy_dek(&erased).unwrap();
        assert!(
            !admit_subject(store.as_ref(), &mut replayed()).unwrap(),
            "{erased}"
        );
    }
}
