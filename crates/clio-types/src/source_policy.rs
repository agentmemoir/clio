// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the source type the server records for a
//! write: provenance is set from the resolved actor, never taken on the
//! caller's word.
//!
//! ## Owns
//! - `SourceType::for_actor`: the source type an actor's write carries
//! - `SourceType::recorded`: the source type an item of a given epistemic kind
//!   is stored with
//!
//! ## Does not own
//! - Resolving the actor from a credential or a declaration (the transports)
//! - The source-type rules a stored item must meet (`item`)
//!
//! ## Boundary
//!
//! Changes to which provenance a write may record should normally require
//! changes here. Changes to scoring by provenance should not.
//!
//! Keep this module focused on server-set provenance.

use crate::{Actor, EpistemicKind, SourceType};

impl SourceType {
    /// How much trust a source type claims; a higher rank scores higher.
    const fn rank(self) -> u8 {
        match self {
            Self::AgentInferred => 0,
            Self::ThirdParty => 1,
            Self::UserStated => 2,
        }
    }

    /// The source type the server records for a write by `actor`.
    ///
    /// A user's own write is `user_stated`; a write by any other actor is
    /// `agent_inferred`. A caller may name a source type that ranks no higher
    /// than that, such as `third_party` for text a user relays from elsewhere;
    /// a claim that ranks higher is replaced by the actor's own source type.
    #[must_use]
    pub const fn for_actor(actor: Actor, claimed: Option<Self>) -> Self {
        let ceiling = match actor {
            Actor::User => Self::UserStated,
            Actor::Agent | Actor::Harness | Actor::System => Self::AgentInferred,
        };
        match claimed {
            Some(claim) if claim.rank() <= ceiling.rank() => claim,
            _ => ceiling,
        }
    }

    /// The source type an item of `kind` is stored with when `actor` writes it.
    ///
    /// A belief always carries the server-set source type from
    /// [`Self::for_actor`]. A fact carries none, so a fact's claim is passed
    /// through unchanged for item validation to refuse.
    #[must_use]
    pub const fn recorded(
        kind: EpistemicKind,
        actor: Actor,
        claimed: Option<Self>,
    ) -> Option<Self> {
        match kind {
            EpistemicKind::Belief => Some(Self::for_actor(actor, claimed)),
            EpistemicKind::Fact => claimed,
        }
    }
}

#[cfg(test)]
#[path = "source_policy_tests.rs"]
mod source_policy_tests;
