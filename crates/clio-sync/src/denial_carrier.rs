// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for applying one denial carrier: what it changes
//! on this node before its denial is recorded, the durable record and its proof,
//! and the answer to a redelivery.
//!
//! ## Owns
//! - `apply_carrier` / `record_carrier_proof`: recording one denial operation
//!   durably and returning the proof that acknowledges it
//! - `redelivery_proof` / `guard_redelivery`: the answer to a carrier whose
//!   journal row already exists
//!
//! ## Does not own
//! - The credential and peer checks a carrier passes, and the subject and pull
//!   guards (`denial_guard`)
//! - The denial operation's wire vocabulary (`denial`)
//! - Moving a bank off the shared key slot (`clio_store::PairSlotStore`)
//!
//! ## Boundary
//!
//! Changes to what an accepted carrier does on this node should normally require
//! changes here. Changes to who may present one should not.
//!
//! Keep this module focused on the effects of one denial carrier.

use crate::apply::{ApplyEngine, ApplyOutcome, ApplyResult, dead_letter, quarantine};
use crate::denial::{
    DenialCarrier, DenialProof, DenialProofBinding, denial_carrier, denial_subject_hash,
    denied_bank_marker,
};
use crate::denial_guard::{CarrierAuthority, carrier_refusal};
use crate::protocol::SyncMutation;
use clio_store::{DeadLetterStatus, ErasureDenial};
use clio_types::{AmError, ErrorCode};

/// The reason a redelivered carrier with other content is quarantined under.
pub(crate) const REASON_CHANGED_CARRIER: &str = "changed_carrier";

const CHANGED_CARRIER_REFUSAL: &str = "refused denial carrier: this node already recorded the \
     request with other covered banks or another state of the shared key. Send every retry of a request \
     with the content of its first delivery, and use a new request for a wider erasure";

/// Durably record the denial one carrier names and return the proof that
/// acknowledges it.
///
/// Every covered bank is recorded under its reserved marker and for its own key
/// slot. The denial of the shared slot follows, unless the carrier says that slot
/// is live. The proof carries the last generation. A redelivery repeats no effect
/// and returns the generation the authority carries.
///
/// # Errors
/// The authority's own error when it refuses or cannot be read, and a refusal
/// when the authority reports no salt fingerprint.
pub(crate) fn record_carrier_proof(
    denial: &dyn ErasureDenial,
    peer_id: &str,
    m: &SyncMutation,
    carrier: &DenialCarrier,
) -> Result<DenialProof, AmError> {
    let fingerprint = denial.salt_fingerprint();
    if fingerprint.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            "the denial authority reports no salt fingerprint; refusing the acknowledgement",
        ));
    }
    let mut generation = 0;
    for bank in carrier.covered_banks() {
        let banks = [bank];
        denial.record_denial(&denied_bank_marker(&banks[0]), None, &banks)?;
        generation = denial.record_denial(&m.entity_id, Some(&banks[0]), &banks)?;
    }
    if !carrier.shared_slot_live {
        generation = denial.record_denial(&m.entity_id, None, &carrier.banks)?;
    }
    let proof = DenialProof {
        request_ref: carrier.request_ref.clone(),
        peer_id: peer_id.to_owned(),
        subject_hash: denial_subject_hash(&fingerprint, &m.entity_id),
        generation,
        salt_fingerprint: fingerprint,
    };
    // The proof is checked before it can travel: a proof that does not bind
    // the operation is never written into an acknowledgement.
    proof.verify(&DenialProofBinding::for_carrier(
        m,
        carrier,
        peer_id,
        &proof.salt_fingerprint,
    ))?;
    Ok(proof)
}

/// Record the denial one mutation carries, journal it, and return the outcome
/// with its durable proof.
///
/// `Ok(None)` when the mutation is not a denial operation, so the caller keeps
/// its ordinary apply behavior. The presenting credential answers here before
/// any marker, denial, or journal row is written: a token whose actor carries
/// no erasure privilege, or that cannot reach every covered bank, is refused
/// and quarantined. A sealed carrier is opened by the push route and reaches
/// this gate as plaintext, so the same check covers both carriers. A malformed
/// carrier is a permanent reject; an authority failure propagates, so no
/// acknowledgement is written.
///
/// # Errors
/// Authority or storage failures (retryable).
pub(crate) fn apply_carrier(
    engine: &ApplyEngine<'_>,
    denial: &dyn ErasureDenial,
    authority: Option<&dyn CarrierAuthority>,
    m: &SyncMutation,
    envelope_json: &str,
    journal_as: &SyncMutation,
) -> Result<Option<ApplyResult>, AmError> {
    let carrier = match denial_carrier(m) {
        Ok(Some(carrier)) => carrier,
        Ok(None) => return Ok(None),
        Err(err) => {
            return dead_letter(engine, m, envelope_json, &err)
                .map(|outcome| Some(ApplyResult::plain(outcome)));
        }
    };
    if let Some((reason_code, detail)) = carrier_refusal(authority, &carrier) {
        return quarantine(engine, &m.bank, m, envelope_json, reason_code, &detail)
            .map(|outcome| Some(ApplyResult::plain(outcome)));
    }
    // A denial of single banks leaves the shared key live, so a covered bank on
    // the shared slot moves to one of its own first: without it, no erasure here
    // could reach that bank alone, and its key would refuse every archive.
    if carrier.shared_slot_live {
        for bank in carrier.covered_banks() {
            engine.sync.move_off_shared_slot(&bank, &m.entity_id)?;
        }
    }
    let proof = record_carrier_proof(denial, &engine.device_id, m, &carrier)?;
    // The journal row is what relays the denial onward, so the record that was
    // just written stays reachable by pull. It relays the sealed form when the
    // carrier arrived sealed, so a downstream keyed reader can open it. A concurrent redelivery that
    // journaled first leaves this append uninserted and still receives the
    // same proof: the authority write above repeated no effect.
    let _ = engine
        .sync
        .journal_append(&crate::journal_row::journal_row(engine, m, journal_as)?)?;
    Ok(Some(ApplyResult::proven(ApplyOutcome::Applied, proof)))
}

/// The durable proof for a denial mutation whose journal row already exists.
///
/// `Ok(None)` when the mutation is not a denial operation. A malformed or
/// unreadable carrier refuses rather than acknowledging: nothing may be
/// acknowledged from a redelivery the authority cannot bind.
///
/// # Errors
/// The authority's own error, or a malformed carrier refusal.
pub(crate) fn redelivery_proof(
    denial: &dyn ErasureDenial,
    peer_id: &str,
    m: &SyncMutation,
) -> Result<Option<DenialProof>, AmError> {
    match denial_carrier(m)? {
        Some(carrier) => record_carrier_proof(denial, peer_id, m, &carrier).map(Some),
        None => Ok(None),
    }
}

/// The outcome of a redelivery of an already-journaled denial carrier that may
/// not be recorded: the presenting credential may not record it, or its content
/// is not the one `journaled_hash` names.
///
/// A journaled id answers a redelivery with a fresh proof, and that proof
/// re-records every covered bank's marker. The credential gate therefore runs
/// before the proof is rebuilt. The journal keeps and relays the first content,
/// so other content would leave this node with a denial its peers never see.
/// `Ok(None)` means the carrier may re-prove.
///
/// # Errors
/// Storage failures.
pub(crate) fn guard_redelivery(
    engine: &ApplyEngine<'_>,
    authority: Option<&dyn CarrierAuthority>,
    m: &SyncMutation,
    envelope_json: &str,
    journaled_hash: &str,
) -> Result<Option<ApplyOutcome>, AmError> {
    let Ok(Some(carrier)) = denial_carrier(m) else {
        return Ok(None);
    };
    if let Some((reason_code, detail)) = carrier_refusal(authority, &carrier) {
        return quarantine(engine, &m.bank, m, envelope_json, reason_code, &detail).map(Some);
    }
    if m.content_hash == journaled_hash {
        return Ok(None);
    }
    // An operator who skipped the refused row lets a pull go on past it.
    let status = engine
        .sync
        .dead_letter_status(&m.bank, &m.sync_mutation_id)?;
    if status == Some(DeadLetterStatus::AckedSkip) {
        return Ok(Some(ApplyOutcome::Duplicate));
    }
    quarantine(
        engine,
        &m.bank,
        m,
        envelope_json,
        REASON_CHANGED_CARRIER,
        CHANGED_CARRIER_REFUSAL,
    )
    .map(Some)
}

#[cfg(test)]
#[path = "denial_carrier_tests.rs"]
mod denial_carrier_tests;
