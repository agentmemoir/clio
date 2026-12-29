// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the request records the subject-bank
//! coordination tests share on both backends.
//!
//! ## Owns
//! - The banks and the subject of the two-bank scenario
//! - A confirmed erasure record, alone and for two banks
//!
//! ## Does not own
//! - The coordination assertions (`subject_bank_coordination_tests` and its
//!   Postgres twin)
//!
//! ## Boundary
//!
//! Changes to a durable request record should normally require changes here.
//!
//! Test-only. Never compiled into production builds.

use crate::subject_request::{
    PeerEnablement, PeerState, RequestKind, RequestScope, RequestState, SubjectRequestRecord,
};
use crate::test_unique::unique;
use std::collections::{BTreeMap, BTreeSet};

/// The bank the confirmed request is bound to.
pub(super) const BANK_A: &str = "bank-a";
/// The second bank that shares the subject key.
pub(super) const BANK_B: &str = "bank-b";
/// The subject both banks hold.
pub(super) const SUBJECT: &str = "subject-1";

/// A confirmed erasure record with the given kind, scope, and peer slots.
pub(super) fn confirmed(
    kind: RequestKind,
    scope: RequestScope,
    peers: BTreeMap<String, PeerState>,
) -> SubjectRequestRecord {
    SubjectRequestRecord {
        request_id: unique("req"),
        kind,
        scope,
        state: RequestState::InProgress,
        verification: None,
        deadline: None,
        actions: BTreeMap::new(),
        paths: BTreeMap::new(),
        peer_banks: BTreeSet::new(),
        peer_enablement: PeerEnablement::for_peer_set(&peers),
        peers,
        exception: None,
        opened_at: None,
        finished_at: None,
    }
}

/// The two-bank scenario record: bank A's subject also lives in bank B.
pub(super) fn two_bank(peer_b: PeerState) -> SubjectRequestRecord {
    let mut peers = BTreeMap::new();
    peers.insert(BANK_B.to_owned(), peer_b);
    let mut record = confirmed(
        RequestKind::Erasure,
        RequestScope::Subject {
            bank_id: BANK_A.into(),
            subject_id: SUBJECT.into(),
        },
        peers,
    );
    record.peer_banks.insert(BANK_B.to_owned());
    record
}
