// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the admission gate the correction and
//! reviewer tests hand to `correct` and `validate`.
//!
//! ## Owns
//! - `gate`: the system default policy over an empty neighbor sample
//!
//! ## Does not own
//! - The gate itself (`clio-write` `update_gate`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use clio_admission::{AdmissionPolicy, RankingEnv, VecSink};
use clio_write::{EmptySignals, UpdateAdmission};

/// An admission gate over the system defaults and an empty bank sample.
pub(crate) fn gate() -> &'static UpdateAdmission<'static> {
    let env: &'static RankingEnv = Box::leak(Box::new(RankingEnv::system_defaults()));
    Box::leak(Box::new(UpdateAdmission {
        policy: AdmissionPolicy::new(env),
        signal_source: &EmptySignals,
        sink: Box::leak(Box::new(VecSink::default())),
    }))
}
