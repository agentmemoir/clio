// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `item:` target of the `temporal_history` façade.
//!
//! ## Owns
//! - Target parsing, point-in-time order and not-found assertions
//!
//! ## Does not own
//! - The chain read itself (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::temporal::{TemporalTargetKind, parse_target};
use crate::test_support::{T0, T1, T2, setup, temporal_args};
use crate::{TemporalHistoryOutcome, temporal_history};
use clio_store::Store;
use clio_types::{
    EpistemicKind, ErrorCode, HistoryPolicy, ItemKind, MemoryItem, SemanticCategory, TimeAxis,
};

#[test]
fn item_target_reads_one_version_and_cuts_at_as_of() {
    let setup = setup();
    let policy = HistoryPolicy::default();
    let item = MemoryItem {
        id: "itm-history".into(),
        bank_id: setup.ctx.bank.as_str().into(),
        subject_id: "subject-1".into(),
        kind: ItemKind::Semantic,
        category: Some(SemanticCategory::ToolConfig),
        episodic_type: None,
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        admission_score: Some(0.8),
        source_ref: None,
        snapshot: None,
        gist: Some("office in Boston".into()),
        context: None,
        valid_from: T0.into(),
        valid_until: None,
        tx_from: T2.into(),
        tx_until: None,
        created_at: T2.into(),
        updated_at: T2.into(),
    };
    setup
        .store
        .create_memory_item(&item, "agent")
        .expect("create");
    assert_eq!(
        parse_target("item:itm-history").expect("parse").0,
        TemporalTargetKind::Item
    );

    for (as_of, axis, expected) in [
        (None, TimeAxis::Valid, 1),
        (Some(T1), TimeAxis::Valid, 1),
        (Some(T1), TimeAxis::Transaction, 0),
    ] {
        let args = temporal_args(&setup, &policy, "item:itm-history", as_of, axis);
        let read = temporal_history(&args).expect("history");
        assert_eq!(read.kind(), TemporalTargetKind::Item);
        assert_eq!(read.len(), expected, "{as_of:?} {axis:?}");
        assert!(matches!(
            read,
            TemporalHistoryOutcome::Item { item_id, .. } if item_id == "itm-history"
        ));
    }

    let missing = temporal_args(&setup, &policy, "item:nope", None, TimeAxis::Valid);
    let error = temporal_history(&missing).unwrap_err();
    assert_eq!(error.code, ErrorCode::ItemNotFound);
    assert_eq!(error.message, "item `nope` not found in bank");
}
