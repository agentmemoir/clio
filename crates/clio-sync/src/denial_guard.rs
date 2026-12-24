// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the denial guards the sync routes apply: the
//! subject guard before any subject data is written, the checks a denial
//! carrier passes before it is recorded, and the bank guard before a pull is
//! served.
//!
//! ## Owns
//! - `content_subject_id` / `subject_verdict`: which payload shapes are
//!   subject-keyed and the three-way verdict for one payload's subject
//! - `sealed_content` / `sealed_subject_id` / `sealed_verdict`: the payload a
//!   serving peer's sync key opens, the subject inside it, and the same
//!   three-way verdict for that subject
//! - `guard_subject`: the verdict a payload's subject must pass before an
//!   upsert or mint path may run
//! - `CarrierAuthority` / `carrier_refusal` / `PullCarrierAuthority`: who may
//!   record a denial carrier, over the push and the pull route
//! - `pull_refusal`: the refusal for a bank a recorded denial covers
//!
//! ## Does not own
//! - The record and proof of an accepted carrier (`denial_carrier`)
//! - The denial operation's wire vocabulary (`denial` owns the carrier, the
//!   proof, and the marker namespace)
//! - The authority and its journal (`ErasureDenial`, implemented outside this
//!   crate)
//! - Route statuses and the acknowledgement body (`server` / `server_push`)
//! - Apply transitions and dead-letter policy (`apply`)
//!
//! ## Boundary
//!
//! Changes to when a denial refuses an apply or a pull should normally require
//! changes here. Changes to the wire carrier or the proof should not.
//!
//! Keep this module focused on the denial guards over the sync paths.

use crate::apply::{ApplyEngine, ApplyOutcome, dead_letter};
use crate::crypto::SyncCipherKey;
use crate::denial::{DenialCarrier, bank_verdict, subject_slot_verdict};
use crate::protocol::{
    ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM, ENTITY_KIND_TASK,
    ENTITY_KIND_TRIPLE, REASON_UNAUTHORIZED_ACTOR, REASON_UNAUTHORIZED_BANK, SyncContent,
    SyncMutation,
};
use clio_store::{DenialVerdict, ErasureDenial, SyncStore};
use clio_types::{AmError, ErrorCode};
use serde_json::Value;

/// The refusal for a credential whose actor carries no erasure privilege.
const DENIAL_ACTOR_REFUSAL: &str = "refused denial carrier: this credential's actor may not record a denial. An \
     erasure denial refuses a subject in every bank it covers, or in every bank that uses the shared key when that \
     key is destroyed, and cannot be undone, so it requires a harness or system actor";

/// What the presenting credential may do with a denial carrier.
///
/// A carrier records one serve marker per covered bank before its proof exists,
/// so every covered bank must be authorized; and its denial can reach every bank
/// on the shared slot, so its actor must carry the erasure privilege. `None` at a
/// call site means the mutation arrived without a credential to check.
pub(crate) trait CarrierAuthority {
    /// Whether the presenting token's actor may durably record a denial.
    fn may_record_denial(&self) -> bool;

    /// Whether the presenting credential may reach `bank` on this node.
    fn bank_authorized(&self, bank: &str) -> bool;

    /// The refusal this authority earns when it may not record at all. The
    /// default names an actor without the erasure privilege; a route whose
    /// authority is a local peer trust decision names that instead.
    fn actor_refusal(&self) -> (&'static str, String) {
        (REASON_UNAUTHORIZED_ACTOR, DENIAL_ACTOR_REFUSAL.to_owned())
    }
}

/// The refusal a pulled denial carrier from an untrusted peer is quarantined
/// under. The serving peer presents no credential on a pull, so the local
/// operator's trust decision for that peer is the only authority there.
pub(crate) const REASON_UNAUTHORIZED_PEER: &str = "unauthorized_peer";

/// The reason code and detail that refuse `carrier`, if any: its actor has no
/// erasure privilege, or it covers a bank the credential cannot reach.
pub(crate) fn carrier_refusal(
    authority: Option<&dyn CarrierAuthority>,
    carrier: &DenialCarrier,
) -> Option<(&'static str, String)> {
    let authority = authority?;
    if !authority.may_record_denial() {
        return Some(authority.actor_refusal());
    }
    carrier
        .covered_banks()
        .into_iter()
        .find(|bank| !authority.bank_authorized(bank))
        .map(|bank| {
            (
                REASON_UNAUTHORIZED_BANK,
                format!("denial carrier covers unauthorized bank {bank}"),
            )
        })
}

/// The subject id one payload carries, for the record kinds that are
/// subject-keyed: an item, belief, or triple record carries it at the top level,
/// a task or failure carries it on its carrier item. `None` for a kind that
/// carries no subject id at all — associations, personas, denial carriers — and
/// for an opaque client-encrypted payload, which carries nothing readable.
#[must_use]
pub fn content_subject_id<'a>(entity_kind: &str, content: &'a Value) -> Option<&'a str> {
    let value = match entity_kind {
        ENTITY_KIND_ITEM | ENTITY_KIND_BELIEF | ENTITY_KIND_TRIPLE => content.get("subject_id"),
        ENTITY_KIND_TASK | ENTITY_KIND_FAILURE => {
            content.get("item").and_then(|item| item.get("subject_id"))
        }
        _ => None,
    };
    value
        .and_then(Value::as_str)
        .filter(|subject_id| !subject_id.is_empty())
}

/// The verdict for the subject a mutation carries, `Clear` when it has none.
///
/// # Errors
/// Storage failures.
pub fn subject_verdict(
    denial: &dyn ErasureDenial,
    sync: &dyn SyncStore,
    m: &SyncMutation,
) -> Result<DenialVerdict, AmError> {
    let subject_id = content_subject_id(&m.entity_kind, m.content_value());
    subject_slot_verdict(denial, sync, &m.bank, subject_id)
}

/// The content one sealed payload carries, opened under the serving peer's sync
/// key, or `None` when this peer cannot read it.
///
/// A sealed row keeps everything inside the ciphertext, so the plaintext readers
/// below and the apply path see no content at all. `None` is the answer in every
/// case this peer cannot speak to: content that is not sealed, a ciphertext the
/// key does not open, and a payload that is not JSON. A row this peer cannot
/// read therefore keeps the behavior it had before the peer held a key.
#[must_use]
pub fn sealed_content(key: &SyncCipherKey, m: &SyncMutation) -> Option<Value> {
    let SyncContent::Cipher(cipher) = &m.content else {
        return None;
    };
    let bytes = key.open(cipher, &m.execution_view().aad()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The subject id one sealed payload carries, once the serving peer's sync key
/// opens it, or `None` when there is nothing to resolve here.
///
/// As for [`sealed_content`], a row this peer cannot read answers `None`, so it
/// is never quarantined on a guess.
#[must_use]
pub fn sealed_subject_id(key: &SyncCipherKey, m: &SyncMutation) -> Option<String> {
    content_subject_id(&m.entity_kind, &sealed_content(key, m)?).map(str::to_owned)
}

/// The verdict for the subject a sealed mutation carries: `Clear` when the row
/// is unsealed, cannot be opened, or carries no readable subject id.
///
/// # Errors
/// Storage failures.
pub fn sealed_verdict(
    denial: &dyn ErasureDenial,
    sync: &dyn SyncStore,
    key: &SyncCipherKey,
    m: &SyncMutation,
) -> Result<DenialVerdict, AmError> {
    subject_slot_verdict(denial, sync, &m.bank, sealed_subject_id(key, m).as_deref())
}

/// Guard the subject data one mutation carries against the current denial.
///
/// `Ok(None)` when the mutation may proceed; `Ok(Some(outcome))` when a
/// recorded denial quarantines it, so a stale create can never become
/// readable; and an error when the authority cannot be read — a refusal that
/// leaves nothing behind, because an unreadable authority is not evidence of
/// a clear subject.
///
/// # Errors
/// The authority's own error when it is unavailable.
pub(crate) fn guard_subject(
    engine: &ApplyEngine<'_>,
    denial: &dyn ErasureDenial,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<Option<ApplyOutcome>, AmError> {
    match subject_verdict(denial, engine.sync, m)? {
        DenialVerdict::Clear => Ok(None),
        DenialVerdict::Denied => dead_letter(
            engine,
            m,
            envelope_json,
            &AmError::new(
                ErrorCode::ErasedSubject,
                "subject is covered by a recorded erasure denial",
            ),
        )
        .map(Some),
        DenialVerdict::AuthorityUnavailable => Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            "the local erasure-denial authority is unreadable; refusing the mutation",
        )),
    }
}

/// The authority a pulled denial carrier is recorded under: the operator's
/// trust decision for the configured peer.
pub(crate) struct PullCarrierAuthority {
    trusted: bool,
}

impl PullCarrierAuthority {
    /// The authority for a peer the operator has, or has not, trusted with
    /// erasure denials.
    #[must_use]
    pub(crate) fn new(trusted: bool) -> Self {
        Self { trusted }
    }
}

impl CarrierAuthority for PullCarrierAuthority {
    fn may_record_denial(&self) -> bool {
        self.trusted
    }

    fn bank_authorized(&self, _bank: &str) -> bool {
        // The row's bank is checked against the requested bank before apply.
        // A covered bank outside it only widens the denial on this node, which
        // is the effect the operator trusted the peer for.
        true
    }

    fn actor_refusal(&self) -> (&'static str, String) {
        (
            REASON_UNAUTHORIZED_PEER,
            "refused denial carrier: the configured sync peer is not trusted to record erasure \
             denials on this node. A denial refuses a subject in every bank it covers, or in every bank \
             that uses the shared key when that key is destroyed, and cannot be undone. Set \
             `sync.trust_erasure_carriers` to true only for a peer you trust with destructive operations"
                .to_owned(),
        )
    }
}

/// Apply one opened pull row; `Ok(true)` means the pull must freeze.
pub(crate) fn apply_pulled_row(
    engine: &ApplyEngine<'_>,
    denial: Option<&dyn ErasureDenial>,
    authority: &PullCarrierAuthority,
    bank: &str,
    m: &SyncMutation,
    envelope_json: &str,
) -> Result<bool, AmError> {
    let result = crate::apply::apply_mutation_guarded_relaying(
        engine,
        denial,
        Some(authority),
        m,
        envelope_json,
        m,
    )?;
    match result.outcome {
        ApplyOutcome::Stale => {
            crate::apply::quarantine_stale(engine, bank, m, envelope_json)?;
        }
        ApplyOutcome::DeadLettered { .. } => return Ok(true),
        _ => {}
    }
    Ok(false)
}

/// The refusal for a pull whose bank a recorded denial covers, or whose
/// authority cannot be read; `Ok(())` when the bank may be served.
///
/// The refusal is per bank because a journal row carries no readable subject,
/// so a served row cannot be resolved to the subject a denial names. Refusing
/// the whole pull is the only fail-closed answer for a covered or unreadable
/// bank; an unrelated bank is unaffected.
///
/// # Errors
/// [`ErrorCode::ErasedSubject`] for a covered bank, [`ErrorCode::ConfigCorrupt`]
/// for an authority that cannot be read.
pub(crate) fn pull_refusal(denial: Option<&dyn ErasureDenial>, bank: &str) -> Result<(), AmError> {
    let Some(denial) = denial else {
        return Ok(());
    };
    match bank_verdict(denial, bank) {
        DenialVerdict::Clear => Ok(()),
        DenialVerdict::Denied => Err(AmError::new(
            ErrorCode::ErasedSubject,
            format!("bank `{bank}` is covered by a recorded erasure denial; refusing the pull"),
        )),
        DenialVerdict::AuthorityUnavailable => Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            "the local erasure-denial authority is unreadable; refusing the pull",
        )),
    }
}

#[cfg(test)]
#[path = "denial_guard_sealed_tests.rs"]
mod denial_guard_sealed_tests;
