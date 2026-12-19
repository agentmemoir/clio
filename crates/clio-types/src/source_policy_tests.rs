// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0

use crate::{Actor, EpistemicKind, SourceType};

#[test]
fn an_agent_cannot_claim_user_stated_or_third_party() {
    for actor in [Actor::Agent, Actor::Harness, Actor::System] {
        for claim in [
            None,
            Some(SourceType::UserStated),
            Some(SourceType::ThirdParty),
        ] {
            assert_eq!(
                SourceType::for_actor(actor, claim),
                SourceType::AgentInferred,
                "{actor:?} {claim:?}"
            );
        }
    }
}

#[test]
fn a_user_write_is_user_stated_and_may_name_a_lower_source() {
    assert_eq!(
        SourceType::for_actor(Actor::User, None),
        SourceType::UserStated
    );
    for claim in SourceType::ALL {
        assert_eq!(SourceType::for_actor(Actor::User, Some(*claim)), *claim);
    }
}

#[test]
fn a_belief_always_records_a_source_and_a_fact_passes_its_claim_through() {
    assert_eq!(
        SourceType::recorded(EpistemicKind::Belief, Actor::Agent, None),
        Some(SourceType::AgentInferred)
    );
    assert_eq!(
        SourceType::recorded(
            EpistemicKind::Belief,
            Actor::Agent,
            Some(SourceType::UserStated)
        ),
        Some(SourceType::AgentInferred)
    );
    assert_eq!(
        SourceType::recorded(EpistemicKind::Fact, Actor::User, None),
        None
    );
    assert_eq!(
        SourceType::recorded(
            EpistemicKind::Fact,
            Actor::Agent,
            Some(SourceType::UserStated)
        ),
        Some(SourceType::UserStated)
    );
}
