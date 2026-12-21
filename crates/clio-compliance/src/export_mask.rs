// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the defensive secret masking of every
//! exported payload record before the export writer serializes it into a
//! bundle: memory items, triples, tasks, failures, beliefs,
//! and persona rows — their prose fields and every optional free-text
//! `context`.
//!
//! ## Owns
//! - `mask_item`: masked clone of the snapshot and inline scrubbing of the
//!   gist and `context` strings
//! - `mask_triples` / `mask_tasks` / `mask_failures` / `mask_beliefs` /
//!   `mask_assoc_edges` / `mask_stable` / `mask_preference`: the same
//!   scrubber applied to the bank-wide domain-record prose and `context`
//!   fields, per content mode
//! - `scrub_context`: the shared rule that a context which scrubs to an empty
//!   string, or which the scrub pushed over the published
//!   [`clio_types::CONTEXT_MAX_BYTES`] maximum, is exported as absent — never
//!   as an empty or over-long string
//! - `OPAQUE_CONTENT` and `sealed`: the content-free placeholders that
//!   `ciphertext_backup` mode writes instead of readable domain-record prose
//!
//! ## Does not own
//! - Item enumeration, filtering, and bundle assembly (`crate::export`)
//! - Secret detection heuristics (`clio_config::secret`)
//! - Import-side masking before a force overwrite (`crate::import_apply`)
//!
//! ## Boundary
//!
//! Changes to which exported fields are masked should normally require
//! changes here. Changes to the bundle layout or the masking heuristics
//! should not require changes here.
//!
//! Keep this module focused on masking exported payload records.

use crate::bundle::ExportContentMode;
use clio_config::secret::{scrub_inline_secrets, scrubbed_clone};
use clio_types::{
    BeliefObject, CONTEXT_MAX_BYTES, FailureRecord, MemoryItem, PersonaPreference,
    PersonaStableEntry, TaskRecord, TripleRecord,
};

/// Content-free placeholder for the required prose fields of a domain record.
///
/// A `ciphertext_backup` bundle carries no DEKs, so it cannot carry readable
/// record content: the readable prose of a triple, task, failure, belief, or
/// persona row is replaced by a placeholder and the optional `context` is
/// dropped, while the record's metadata inventory (ids, keys, timestamps,
/// scores, enums, evidence refs) stays complete.
///
/// Two forms exist:
///
/// - [`OPAQUE_CONTENT`], the shared constant, for prose that is NOT part of a
///   record's identity (task definition, failure prose, persona stable value).
/// - [`sealed`], `[ciphertext_backup: content sealed {id}][:field]`, a
///   deterministic per-record (and per-field) placeholder for identity-bearing
///   prose (belief proposition, triple subject/predicate/object, assoc-edge
///   relationship). A constant would collapse distinct records onto one
///   identity key — for beliefs the identity is `(bank_id, proposition_key)`
///   and `proposition_key` lowercases the text — and make the bundle
///   unrestorable.
pub(crate) const OPAQUE_CONTENT: &str = "[ciphertext_backup: content sealed]";

/// Deterministic content-free placeholder for ONE prose field of one record:
/// distinct record ids (and field suffixes) yield distinct placeholders, and
/// the sealed prefix marks the text as masked content, not a real proposition.
fn sealed(id: &str, field: &str) -> String {
    if field.is_empty() {
        format!("[ciphertext_backup: content sealed {id}]")
    } else {
        format!("[ciphertext_backup: content sealed {id}:{field}]")
    }
}

/// Scrub the optional free-text `context` of any exported record.
///
/// A scrub result that is empty is treated as absent: record validators
/// reject an empty `context` on import, so an emptied scrub must never be
/// written as `Some("")`. A scrub can also EXPAND a value — every secret
/// becomes the 10-character `[REDACTED]` — so the scrubbed result is
/// re-checked against the published [`CONTEXT_MAX_BYTES`] maximum and dropped
/// to absent when it exceeds it: a scrub must never push a value over the
/// bound that import validators enforce.
pub(crate) fn scrub_context(context: Option<&str>) -> Option<String> {
    context
        .map(scrub_inline_secrets)
        .filter(|c| !c.is_empty() && c.len() <= CONTEXT_MAX_BYTES)
}

/// The `context` an exported record carries in `mode`.
///
/// `dsar_plaintext` keeps the masked (scrubbed, bounded) value;
/// `ciphertext_backup` carries no readable record content, so the value is
/// absent entirely in that mode.
fn exported_context(context: Option<&str>, mode: ExportContentMode) -> Option<String> {
    match mode {
        ExportContentMode::DsarPlaintext => scrub_context(context),
        ExportContentMode::CiphertextBackup => None,
    }
}

/// Decrypt (already done by the store) then defensively mask content halves and
/// the descriptive source context.
pub(crate) fn mask_item(mut item: MemoryItem) -> MemoryItem {
    if let Some(snapshot) = item.snapshot.as_mut() {
        *snapshot = scrubbed_clone(snapshot);
    }
    if let Some(gist) = item.gist.as_mut() {
        *gist = scrub_inline_secrets(gist);
    }
    item.context = scrub_context(item.context.as_deref());
    item
}

/// Scrub every triple's prose and optional `context`.
///
/// `dsar_plaintext` runs subject/predicate/object through the inline secret
/// scrubber (non-secret text passes through unchanged). In
/// `ciphertext_backup` mode the readable SPO content is replaced by per-record
/// [`sealed`] placeholders, so distinct triples keep distinct identities.
pub(crate) fn mask_triples(triples: &mut [TripleRecord], mode: ExportContentMode) {
    for triple in triples {
        triple.context = exported_context(triple.context.as_deref(), mode);
        match mode {
            ExportContentMode::CiphertextBackup => {
                triple.subject = sealed(&triple.id, "subject");
                triple.predicate = sealed(&triple.id, "predicate");
                triple.object = sealed(&triple.id, "object");
            }
            ExportContentMode::DsarPlaintext => {
                triple.subject = scrub_inline_secrets(&triple.subject);
                triple.predicate = scrub_inline_secrets(&triple.predicate);
                triple.object = scrub_inline_secrets(&triple.object);
            }
        }
    }
}

/// Scrub a task's definition, steps, and optional `context`.
///
/// In `ciphertext_backup` mode the definition becomes [`OPAQUE_CONTENT`] and
/// the step list is emptied: neither is carried as readable content.
pub(crate) fn mask_tasks(tasks: &mut [TaskRecord], mode: ExportContentMode) {
    for task in tasks {
        task.context = exported_context(task.context.as_deref(), mode);
        if mode == ExportContentMode::CiphertextBackup {
            OPAQUE_CONTENT.clone_into(&mut task.definition);
            task.steps.clear();
        } else {
            task.definition = scrub_inline_secrets(&task.definition);
            for step in &mut task.steps {
                *step = scrub_inline_secrets(step);
            }
        }
    }
}

/// Scrub a failure's prose fields and optional `context`.
///
/// In `ciphertext_backup` mode `what_failed` and `lesson` become
/// [`OPAQUE_CONTENT`].
pub(crate) fn mask_failures(failures: &mut [FailureRecord], mode: ExportContentMode) {
    for failure in failures {
        failure.context = exported_context(failure.context.as_deref(), mode);
        if mode == ExportContentMode::CiphertextBackup {
            OPAQUE_CONTENT.clone_into(&mut failure.what_failed);
            OPAQUE_CONTENT.clone_into(&mut failure.lesson);
        } else {
            failure.what_failed = scrub_inline_secrets(&failure.what_failed);
            failure.lesson = scrub_inline_secrets(&failure.lesson);
        }
    }
}

/// Scrub a belief's proposition and optional `context`.
///
/// In `ciphertext_backup` mode the proposition becomes a per-record [`sealed`]
/// placeholder (a shared constant would collapse every belief onto one
/// lowercased proposition key); the confidence trajectory (times, scores,
/// evidence refs) stays.
pub(crate) fn mask_beliefs(beliefs: &mut [BeliefObject], mode: ExportContentMode) {
    for belief in beliefs {
        belief.context = exported_context(belief.context.as_deref(), mode);
        if mode == ExportContentMode::CiphertextBackup {
            belief.proposition = sealed(&belief.id, "");
        } else {
            belief.proposition = scrub_inline_secrets(&belief.proposition);
        }
    }
}

/// Scrub an assoc edge's free-text prose per content mode.
///
/// `relationship` is the record's only free-text field (and a required
/// identity part for explicit edges), so `dsar_plaintext` scrubs it inline and
/// `ciphertext_backup` replaces it with a per-record [`sealed`] placeholder
/// The id/enum/weight/timestamp fields are metadata, not prose: they
/// stay untouched in both modes.
pub(crate) fn mask_assoc_edges(edges: &mut [clio_store::AssocEdgeRecord], mode: ExportContentMode) {
    for edge in edges {
        edge.relationship = match mode {
            ExportContentMode::DsarPlaintext => {
                edge.relationship.take().map(|r| scrub_inline_secrets(&r))
            }
            ExportContentMode::CiphertextBackup => edge
                .relationship
                .take()
                .map(|_| sealed(&edge.id, "relationship")),
        };
    }
}

/// Scrub a persona stable version's value and optional `context`.
///
/// In `ciphertext_backup` mode the value becomes [`OPAQUE_CONTENT`].
pub(crate) fn mask_stable(entry: &mut PersonaStableEntry, mode: ExportContentMode) {
    entry.context = exported_context(entry.context.as_deref(), mode);
    if mode == ExportContentMode::CiphertextBackup {
        OPAQUE_CONTENT.clone_into(&mut entry.value);
    } else {
        entry.value = scrub_inline_secrets(&entry.value);
    }
}

/// Scrub a persona preference row's optional `context`.
///
/// The numeric `value` and `trend` are scores, not prose: they stay in both
/// content modes as part of the record's metadata inventory.
pub(crate) fn mask_preference(pref: &mut PersonaPreference, mode: ExportContentMode) {
    pref.context = exported_context(pref.context.as_deref(), mode);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scrub can EXPAND a value (every secret becomes the 10-character
    /// `[REDACTED]`), so a value that fits the published maximum before
    /// the scrub must never be written as an over-long `context` afterwards.
    #[test]
    fn scrub_context_drops_a_value_the_scrub_pushed_over_the_maximum() {
        let expanding = format!("{}token: a", "x".repeat(CONTEXT_MAX_BYTES - 8));
        assert_eq!(expanding.len(), CONTEXT_MAX_BYTES);
        assert_eq!(scrub_context(Some(&expanding)), None);

        let fitting = "y".repeat(CONTEXT_MAX_BYTES);
        assert_eq!(
            scrub_context(Some(&fitting)).map(|context| context.len()),
            Some(CONTEXT_MAX_BYTES)
        );
        assert_eq!(scrub_context(None), None);
        assert_eq!(scrub_context(Some("")), None);
    }

    /// A secret written as prose inside a snapshot value leaves the export
    /// scrubbed, the same as one in the gist: a `key: value` pair, a quoted
    /// JSON key, a bearer token, and the password of a database address.
    #[test]
    fn mask_item_scrubs_inline_secrets_inside_snapshot_values() {
        let item = MemoryItem {
            id: "itm-1".into(),
            bank_id: "b".into(),
            subject_id: "itm-1".into(),
            kind: clio_types::ItemKind::Semantic,
            category: Some(clio_types::SemanticCategory::ALL[0].0),
            episodic_type: None,
            epistemic_kind: clio_types::EpistemicKind::Fact,
            source_type: None,
            confidence: None,
            admission_score: None,
            source_ref: None,
            context: Some("seen in postgres://admin:Pw-URL-54@db.internal/prod".into()),
            snapshot: Some(serde_json::json!({
                "entity": "api_key: sk-live-SECRET",
                "json_prose": "cfg {\"password\": \"Pw-JSON-54\"}",
                "bearer_prose": "Authorization: Bearer Pw-BEARER-54",
            })),
            gist: Some("password: hunter2 at mysql://root:Pw-GIST-54@db/x".into()),
            valid_from: "2026-01-01T00:00:00Z".into(),
            valid_until: None,
            tx_from: "2026-01-01T00:00:00Z".into(),
            tx_until: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        };
        let masked = mask_item(item);
        let snapshot = masked.snapshot.expect("snapshot kept").to_string();
        for leaked in ["sk-live-SECRET", "Pw-JSON-54", "Pw-BEARER-54"] {
            assert!(!snapshot.contains(leaked), "{snapshot}");
        }
        let gist = masked.gist.expect("gist kept");
        assert!(
            !gist.contains("hunter2") && !gist.contains("Pw-GIST-54"),
            "{gist}"
        );
        let context = masked.context.expect("context kept");
        assert!(!context.contains("Pw-URL-54"), "{context}");
    }

    const SECRET: &str = "password: hunter2";

    /// One record of each domain kind, every prose and context field holding
    /// an inline secret.
    struct Records {
        triples: Vec<TripleRecord>,
        tasks: Vec<TaskRecord>,
        failures: Vec<FailureRecord>,
        beliefs: Vec<BeliefObject>,
        edges: Vec<clio_store::AssocEdgeRecord>,
        stable: PersonaStableEntry,
        pref: PersonaPreference,
    }

    fn records() -> Records {
        use crate::export_tests as fx;
        let mut triple = fx::triple("b");
        triple.subject = SECRET.into();
        triple.context = Some(SECRET.into());
        let mut task = fx::task("b").1;
        task.definition = SECRET.into();
        task.steps = vec![SECRET.into()];
        task.context = Some(SECRET.into());
        let mut failure = fx::failure("b").1;
        failure.what_failed = SECRET.into();
        failure.lesson = SECRET.into();
        let mut belief = fx::belief("b");
        belief.proposition = SECRET.into();
        let mut stable = fx::stable("b", SECRET, "2026-01-01T00:00:00Z");
        stable.context = Some(SECRET.into());
        Records {
            triples: vec![triple],
            tasks: vec![task],
            failures: vec![failure],
            beliefs: vec![belief],
            edges: vec![clio_store::AssocEdgeRecord {
                id: "edge-1".into(),
                bank_id: "b".into(),
                source_id: "a".into(),
                target_id: "c".into(),
                assoc_kind: clio_store::AssocKind::Explicit,
                relationship: Some(SECRET.into()),
                weight: 0.5,
                last_updated_at: "2026-01-01T00:00:00Z".into(),
            }],
            stable,
            pref: PersonaPreference {
                context: Some(SECRET.into()),
                bank_id: "b".into(),
                key: "brevity_affinity".into(),
                value: 0.7,
                trend: 0.6,
                confidence: None,
                source: "explicit".into(),
                source_ref: None,
                admission_score: 0.7,
                as_of: "2026-01-01T00:00:00Z".into(),
            },
        }
    }

    /// Every domain-record mask leaves no readable secret in either mode.
    #[test]
    fn domain_record_masks_leave_no_secret_in_either_mode() {
        for mode in [
            ExportContentMode::DsarPlaintext,
            ExportContentMode::CiphertextBackup,
        ] {
            let mut r = records();
            mask_triples(&mut r.triples, mode);
            mask_tasks(&mut r.tasks, mode);
            mask_failures(&mut r.failures, mode);
            mask_beliefs(&mut r.beliefs, mode);
            mask_assoc_edges(&mut r.edges, mode);
            mask_stable(&mut r.stable, mode);
            mask_preference(&mut r.pref, mode);
            let all = format!(
                "{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
                r.triples, r.tasks, r.failures, r.beliefs, r.edges, r.stable, r.pref
            );
            assert!(!all.contains("hunter2"), "{mode:?}: {all}");
            let sealed_edge = r.edges[0].relationship.as_deref().unwrap_or_default();
            let sealed = sealed_edge.starts_with("[ciphertext_backup");
            assert_eq!(
                sealed,
                mode == ExportContentMode::CiphertextBackup,
                "{mode:?}"
            );
            assert_eq!(
                r.pref.context.is_some(),
                mode == ExportContentMode::DsarPlaintext
            );
        }
    }
}
