// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the persona-document repository contract
//! and its shared write helpers.
//!
//! ## Owns
//! - The `PersonaStore` trait (stable put / preference upsert+read / document
//!   read / history)
//! - Deterministic persona-row ids and DEK seal/open helpers (sealed under
//!   the bank's own key slot, `crate::bank_slot`),
//!   including the optional sealed `context` on persona records
//! - Shared persona write helpers: PII-safe context stats and the
//!   `audit_events` detail builder for persona writes
//!
//! ## Does not own
//! - SQL for either backend (see `sqlite_persona`, `postgres_persona`)
//! - Admission scoring, budget truncation, or tool orchestration (`clio-persona`)
//! - EMA math (the shared continuous engine owns preference value/trend state)
//!
//! ## Boundary
//!
//! Changes to the persona repository surface should normally require changes here.
//! Changes to persona domain shapes should not require changes here.
//!
//! Keep this module focused on the persona repository contract and id/crypto helpers.

use crate::content_read_errors::{open_carried_text, open_optional_text, unopened_texts};
use crate::dek::{CiphertextEnvelope, DekProvider};
use clio_types::{
    AmError, ErrorCode, PersonaDocument, PersonaPreference, PersonaStableEntry, validate_context,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Monotonic suffix so two rows sharing one caller timestamp cannot collide.
static PERSONA_SEQ: AtomicU64 = AtomicU64::new(0);

/// Repository for the persona companion document.
///
/// Storage model (documented choice): **dedicated persona tables**, not
/// item-backed rows. Semantic `store(..., category=persona)` items are a
/// different subsystem and never feed `persona_get`; the companion document is
/// assembled only from `persona_stable_entries` + `persona_preferences`, so
/// category-`persona` items cannot bypass the companion token budget.
///
/// Stable values are content-encrypted under the bank's own key slot
/// ([`crate::bank_slot()`]); preferences stay numeric at rest.
pub trait PersonaStore: Send + Sync {
    /// Insert one new open stable version; closes the prior open version of the
    /// same `(bank, key)` on both time axes (never deletes invalidation).
    ///
    /// Context (ordinary updates preserve context): a version written
    /// without a caller context inherits the currently-open version's sealed
    /// context into the new version (a truly new key stays without one). A
    /// supplied context is the explicit audited replacement act for the new
    /// version; prior versions keep their own context in history.
    ///
    /// # Errors
    /// Validation, crypto, or storage failures. Fail-closed with
    /// `ErasedSubject` when the bank's persona context was purged by a
    /// verified compliance erasure (`persona_erase_tombstones`): persona rows
    /// cannot name the erased subject, so a later persona write into the bank
    /// would resurrect purged context.
    fn put_stable_entry(&self, entry: &PersonaStableEntry, actor: &str) -> Result<(), AmError>;

    /// Upsert one preference row. `value`/`trend`/`as_of` come from the shared
    /// engine; on conflict the stored create-time `admission_score` is retained.
    ///
    /// Context (ordinary updates preserve context): a supplied `Some`
    /// context is sealed and replaces the row's stored context, taking effect
    /// at this write's `as_of`; a `None` context is an ordinary update that
    /// preserves both the stored context and its effective time (never
    /// cleared). The effective time gates point-in-time series reads
    /// (`ContinuousStore::continuous_series`).
    ///
    /// # Errors
    /// Validation or storage failures. Fail-closed with `ErasedSubject` when
    /// the bank's persona context was purged by a verified compliance erasure
    /// (`persona_erase_tombstones`).
    fn put_preference_state(&self, pref: &PersonaPreference, actor: &str) -> Result<(), AmError>;

    /// Assemble the current document for one bank: open stable entries plus
    /// preference rows. Empty document when the bank has none.
    ///
    /// # Errors
    /// Crypto or storage failures.
    fn get_persona_document(&self, bank_id: &str) -> Result<PersonaDocument, AmError>;

    /// Names each preference and current stable key of `bank_id` whose sealed
    /// context this key store cannot open, so the reads here return it without
    /// one. A context whose key an erasure destroyed is not named.
    ///
    /// # Errors
    /// The key store cannot be read, or storage failures.
    fn unopened_persona_contexts(&self, bank_id: &str) -> Result<Vec<String>, AmError>;

    /// Read one preference row directly from `persona_preferences` (no stable
    /// entries loaded; values stay numeric at rest). Only the optional context
    /// is DEK-opened, tolerantly (`None` when absent or unreadable). Missing
    /// key or bank returns `None`.
    ///
    /// # Errors
    /// Storage failures.
    fn get_preference(
        &self,
        bank_id: &str,
        key: &str,
    ) -> Result<Option<PersonaPreference>, AmError>;

    /// All retained versions of one stable key, oldest first (slice-15 feed:
    /// invalidation history is retained, never deleted).
    ///
    /// # Errors
    /// Crypto or storage failures. Cross-bank reads fail closed with an empty vector.
    fn stable_history(&self, bank_id: &str, key: &str) -> Result<Vec<PersonaStableEntry>, AmError>;

    /// Raw stable-value ciphertext for security inspection tests.
    ///
    /// # Errors
    /// Storage failures.
    fn inspect_stable_ciphertext(
        &self,
        bank_id: &str,
        key: &str,
    ) -> Result<Option<String>, AmError>;
}

/// Collision-resistant persona row id.
pub(crate) fn unique_persona_id(prefix: &str, bank_id: &str, key: &str) -> String {
    let seq = PERSONA_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{prefix}-{bank_id}-{key}-{nanos}-{seq}")
}

/// Row identity for one stored version of a stable persona entry.
///
/// The stored row id is part of the identity: `valid_from` alone is not unique
/// when two writes share one `as_of`, so it cannot separate their ciphertexts.
pub(crate) fn stable_row_id(bank_id: &str, key: &str, as_of: &str, id: &str) -> String {
    crate::dek::composite_row_id(&["pse", bank_id, key, as_of, id])
}

/// Row identity for one preference row.
pub(crate) fn preference_row_id(bank_id: &str, key: &str) -> String {
    crate::dek::composite_row_id(&["ppf", bank_id, key])
}

/// Seal a persona value string under the bank's own key slot.
pub(crate) fn seal_persona_value(
    kms: &dyn DekProvider,
    row_id: &str,
    bank_id: &str,
    value: &str,
) -> Result<String, AmError> {
    Ok(kms
        .encrypt(
            "persona.value",
            row_id,
            &crate::bank_slot::bank_slot(kms, bank_id)?,
            value.as_bytes(),
        )?
        .to_storage_string())
}

/// Seal an optional persona `context` string under the bank's own key slot.
///
/// `None` yields `None` (nothing written to `context_cipher`); a supplied
/// value is validated (`validate_context`) and fails closed, so an invalid
/// context reaches the caller before any write happens.
///
/// # Errors
/// Invalid context (empty or over `CONTEXT_MAX_BYTES`) or crypto failures.
pub(crate) fn seal_persona_context(
    kms: &dyn DekProvider,
    row_id: &str,
    bank_id: &str,
    context: Option<&str>,
) -> Result<Option<String>, AmError> {
    match context {
        None => Ok(None),
        Some(text) => {
            validate_context(text)?;
            Ok(Some(
                kms.encrypt(
                    "persona.context",
                    row_id,
                    &crate::bank_slot::bank_slot(kms, bank_id)?,
                    text.as_bytes(),
                )?
                .to_storage_string(),
            ))
        }
    }
}

/// Open sealed persona `context` ciphertext back into plaintext, with the
/// tolerance of [`open_optional_text`].
///
/// # Errors
/// The key store cannot be read.
pub(crate) fn open_persona_context(
    kms: &dyn DekProvider,
    row_id: &str,
    cipher: Option<&str>,
) -> Result<Option<String>, AmError> {
    open_optional_text(kms, "persona.context", row_id, cipher)
}

/// [`open_persona_context`] for a write, as [`open_carried_text`].
pub(crate) fn carried_persona_context(
    kms: &dyn DekProvider,
    row_id: &str,
    cipher: Option<&str>,
) -> Result<Option<String>, AmError> {
    open_carried_text(kms, "persona.context", row_id, cipher)
}

/// Every sealed persona context of one bank that a read can return, on either
/// backend: `(stable, key, valid_from, id, ciphertext)`.
pub(crate) const PERSONA_CONTEXTS_SQL: &str = "SELECT 0, attr_key, '', '', context_cipher \
    FROM persona_preferences WHERE bank_id = $1 AND context_cipher IS NOT NULL \
    UNION ALL SELECT 1, attr_key, valid_from, id, context_cipher \
    FROM persona_stable_entries WHERE bank_id = $1 AND context_cipher IS NOT NULL \
    AND attr_key IN (SELECT attr_key FROM persona_stable_entries \
    WHERE bank_id = $1 AND valid_until IS NULL) ORDER BY 1, 2, 3, 4";

/// The rows of [`PERSONA_CONTEXTS_SQL`] whose context does not open, by name.
pub(crate) fn name_unopened_persona_contexts(
    kms: &dyn DekProvider,
    bank_id: &str,
    rows: Vec<(i32, String, String, String, String)>,
) -> Result<Vec<String>, AmError> {
    let rows = rows
        .into_iter()
        .map(|(stable, key, valid_from, id, cipher)| {
            if stable == 0 {
                (
                    format!("preference {key}"),
                    preference_row_id(bank_id, &key),
                    cipher,
                )
            } else {
                let row_id = stable_row_id(bank_id, &key, &valid_from, &id);
                (format!("stable entry {key}"), row_id, cipher)
            }
        });
    unopened_texts(kms, "persona.context", rows.collect())
}

/// Open persona value ciphertext back into plaintext.
pub(crate) fn open_persona_value(
    kms: &dyn DekProvider,
    row_id: &str,
    cipher: &str,
) -> Result<String, AmError> {
    let envelope = CiphertextEnvelope::from_storage_string(cipher)?;
    let bytes = kms.decrypt("persona.value", row_id, &envelope)?;
    String::from_utf8(bytes).map_err(|_| {
        AmError::new(
            ErrorCode::Internal,
            "persona value ciphertext is not valid UTF-8",
        )
    })
}

/// Fixed domain-separation salt for the persona context change-detection
/// hash.
pub(crate) const PERSONA_CONTEXT_HASH_DOMAIN: &[u8] = b"clio-persona-context-telemetry";

/// PII-safe persona context telemetry for `audit_events.detail_json`:
/// presence, UTF-8 byte length, and a hash for change detection only. The raw
/// context value never enters telemetry.
pub(crate) fn persona_context_stats(context: Option<&str>) -> serde_json::Value {
    match context {
        Some(context) => serde_json::json!({
            "context_present": true,
            "context_len": context.len(),
            "context_hash": crate::erase_hash::sha256_hex(PERSONA_CONTEXT_HASH_DOMAIN, context),
        }),
        None => serde_json::json!({"context_present": false, "context_len": 0}),
    }
}

/// audit detail for one persona write: record kind and key, the context
/// action (replaced / preserved / set / none), and presence + length + hash
/// stats for the prior and effective context values. Never the raw text and
/// never a sealed copy of it.
///
/// No ciphertext is retained here on purpose: `audit_events` is append-only
/// and erasure cannot rewrite it, so a sealed prior value stored in the detail
/// would survive the subject's erasure as a decryptable derived copy.
///  Change detection uses the presence/length/hash stats only; versioned
/// rows (stable entries) keep their own prior ciphertext in the closed history
/// row, which the erase path clears.
pub(crate) fn persona_audit_detail(
    kind: &str,
    key: &str,
    action: &str,
    prior_context: Option<&str>,
    new_context: Option<&str>,
) -> String {
    let mut detail = serde_json::Map::new();
    detail.insert("persona".into(), serde_json::json!(kind));
    detail.insert("key".into(), serde_json::json!(key));
    detail.insert("context_action".into(), serde_json::json!(action));
    if let Some(prior) = prior_context {
        detail.insert("context_prior_present".into(), serde_json::json!(true));
        detail.insert("context_prior_len".into(), serde_json::json!(prior.len()));
        detail.insert(
            "context_prior_hash".into(),
            serde_json::json!(crate::erase_hash::sha256_hex(
                PERSONA_CONTEXT_HASH_DOMAIN,
                prior
            )),
        );
    } else {
        detail.insert("context_prior_present".into(), serde_json::json!(false));
        detail.insert("context_prior_len".into(), serde_json::json!(0));
    }
    let effective = persona_context_stats(new_context);
    if let Some(map) = effective.as_object() {
        for (key, value) in map {
            detail.insert(key.clone(), value.clone());
        }
    }
    serde_json::Value::Object(detail).to_string()
}

/// The context action label for one persona write: a caller-supplied
/// context is the explicit replacement act (`replaced`, or `set` when the
/// record had no prior context); an omitted context is an ordinary update
/// (`preserved` when a context existed, `none` otherwise).
pub(crate) fn persona_context_action(supplied: bool, prior_present: bool) -> &'static str {
    match (supplied, prior_present) {
        (true, true) => "replaced",
        (true, false) => "set",
        (false, true) => "preserved",
        (false, false) => "none",
    }
}

/// Reject empty required strings on the persona write path.
pub(crate) fn persona_require_nonempty(value: &str, label: &str) -> Result<(), AmError> {
    if value.is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("{label} is required"),
        ));
    }
    Ok(())
}

/// Map a driver error from an open-row insert into a structured conflict error.
pub(crate) fn map_persona_insert(result: Result<u64, String>) -> Result<(), AmError> {
    match result {
        Ok(_) => Ok(()),
        Err(msg) => {
            if msg.contains("UNIQUE") || msg.contains("unique") || msg.contains("duplicate key") {
                Err(AmError::new(
                    ErrorCode::InvalidArgument,
                    "concurrent persona stable put for the same key; retry the put",
                ))
            } else {
                Err(AmError::new(
                    ErrorCode::Internal,
                    format!("persona insert: {msg}"),
                ))
            }
        }
    }
}

#[cfg(test)]
#[path = "persona_store_tests.rs"]
mod persona_store_tests;

#[cfg(test)]
#[path = "persona_store_persona_tests.rs"]
pub(crate) mod persona_store_persona_tests;

#[cfg(test)]
#[path = "persona_store_context_read_tests.rs"]
pub(crate) mod persona_store_context_read_tests;
