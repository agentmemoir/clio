// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the distilled-unit calls of the crash-seam
//! store double: it forwards them, and fails the armed revision write or claim
//! completion.
//!
//! ## Owns
//! - The failing `revise_distilled_unit` and `complete_distill_intent` overrides
//!
//! ## Does not own
//! - The armed flags and the other store calls (`hub_distill_test_support`)
//!
//! ## Boundary
//!
//! Changes to the distilled-unit store contract should require changes here.
//!
//! Test-only. Never compiled into production builds.

use super::CrashSeam;
use clio_store::{ClaimedSourceState, DistillIntent, DistilledUnitRecord};
use clio_types::{AmError, ErrorCode, MemoryItem};

impl clio_store::DistilledUnitStore for CrashSeam {
    forward_store! {
        list_distilled_units(bank_id: &str) -> Result<Vec<DistilledUnitRecord>, AmError>;
        update_distilled_unit(
            record: &DistilledUnitRecord,
            actor: &str,
        ) -> Result<(), AmError>;
        update_distilled_unit_if_unchanged(
            expected: &DistilledUnitRecord,
            updated: &DistilledUnitRecord,
            actor: &str,
        ) -> Result<bool, AmError>;
        quotes_no_unit_or_discarded(bank_id: &str, ids: &[String]) -> Result<bool, AmError>;
        distilled_unit_claim_state(
            bank_id: &str,
            claim_ids: &[String],
        ) -> Result<Vec<ClaimedSourceState>, AmError>;
        write_distill_intent(bank_id: &str, intent: &DistillIntent) -> Result<bool, AmError>;
        get_distill_intent(
            bank_id: &str,
            hub_id: &str,
        ) -> Result<Option<DistillIntent>, AmError>;
    }

    /// The unit-write fault, on a revision.
    fn revise_distilled_unit(
        &self,
        record: &DistilledUnitRecord,
        new_item: &MemoryItem,
        actor: &str,
    ) -> Result<(), AmError> {
        self.take_unit_write_fault()?;
        self.inner.revise_distilled_unit(record, new_item, actor)
    }

    /// The seam's second fault: when armed, fail the one claim completion and
    /// disarm, so the wave sees a storage error in the window after the unit
    /// lands but before the claim is stamped complete.
    /// The explicit closure keeps the poisoned mutex usable.
    #[allow(clippy::redundant_closure_for_method_calls)]
    fn complete_distill_intent(
        &self,
        bank_id: &str,
        hub_id: &str,
        revision_item_id: &str,
    ) -> Result<bool, AmError> {
        let fire = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.claim_armed {
                state.claim_armed = false;
                state.claim_fired += 1;
                true
            } else {
                false
            }
        };
        if fire {
            return Err(AmError::new(
                ErrorCode::Internal,
                "crash seam refused the claim completion",
            ));
        }
        self.inner
            .complete_distill_intent(bank_id, hub_id, revision_item_id)
    }
}
