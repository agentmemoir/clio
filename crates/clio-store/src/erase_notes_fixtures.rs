// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the free-text notes an erasure test writes
//! about a subject's records, through the same store calls production uses.
//!
//! ## Owns
//! - One marker in every note column and audit detail of the subject's records
//! - A second marker in the notes of a record that stays, and in a note about
//!   the bank
//! - A third marker in the note about a link that was removed between records
//!   that stay
//! - Rows written by SQL about records no table holds, as an earlier erasure or
//!   an earlier version left them
//! - Audit rows whose detail is not a JSON object
//! - The parts of ids and notes that pattern matching or text functions treat
//!   in a special way
//!
//! ## Does not own
//! - The whole-database marker scan (each backend's own test module)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::assoc::{coactivation_id, explicit_id};
use crate::audit_model::CorrectionSpec;
use crate::belief_store::BeliefStore;
use crate::belief_store::belief_store_belief_tests::mk_belief;
use crate::erase_test_support::{link_hub, memory_item, unique};
use crate::hygiene_store::{HygieneLogEntry, HygieneStore};
use crate::model::{AssocEdgeRecord, AssocKind};
use crate::store::Store;
use crate::sync_store::{SyncConflictRow, SyncStore};
use serde_json::json;

const AT: &str = "2026-06-02T00:00:00Z";

/// Tables that hold a marker once [`seed_notes`] has run.
pub(crate) const NOTE_TABLES: [&str; 5] = [
    "assoc_edges",
    "audit_events",
    "hygiene_audit_logs",
    "items",
    "sync_conflicts",
];

/// Detail keys of the seeded audit and hygiene-log rows that hold no free text.
pub(crate) const PLAIN_DETAIL_KEYS: [&str; 17] = [
    "action",
    "confidence",
    "context_hash",
    "context_len",
    "context_present",
    "corrected",
    "corrected_by",
    "corrects_item_id",
    "created",
    "entry_count",
    "prior_context_len",
    "prior_context_present",
    "result",
    "source",
    "source_id",
    "source_type",
    "weight",
];

/// The names one seeded bank uses.
pub(crate) struct Notes {
    pub(crate) bank: String,
    pub(crate) subject: String,
    pub(crate) belief: String,
    /// Written about the subject's records, and about nothing else.
    pub(crate) erased: String,
    /// Written about another subject's records and about the bank, and about
    /// nothing else.
    pub(crate) kept: String,
    /// Written about a removed link between another subject's records.
    pub(crate) removed: String,
}

fn link(s: &impl Store, bank: &str, source: &str, target: &str, text: &str) -> String {
    let id = explicit_id(bank, source, target, text);
    link_as(s, bank, &id, [source, target], text);
    id
}

/// A link under a given id, as an import writes it.
fn link_as(s: &impl Store, bank: &str, id: &str, [source, target]: [&str; 2], text: &str) {
    s.put_assoc_edge(&AssocEdgeRecord {
        id: id.into(),
        bank_id: bank.into(),
        source_id: source.into(),
        target_id: target.into(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some(text.into()),
        weight: 1.0,
        last_updated_at: AT.into(),
    })
    .expect("edge");
    s.record_assoc_audit(
        bank,
        "graph_link",
        Some(id),
        "agent",
        &json!({"edge_id": id, "relationship": text, "weight": 1.0}),
    )
    .expect("edge audit");
}

/// Links whose ids were built for another bank: two that are still there, one of
/// them with endpoints no item has, one that is already gone, and one between
/// records that stay. The reason of a forced import is on a co-activation link:
/// one that was pruned afterwards, and one between records that stay.
fn import_links(
    s: &(impl Store + SyncStore),
    bank: &str,
    source: &str,
    ends: [&str; 3],
    text: [&str; 2],
) {
    let [item, kept, peer] = ends;
    // A pair of items holds each relationship once.
    let [text, kept_text] = &text.map(|text| format!("{text} imported"));
    let imported = |from: &str, to: &str, text: &str| {
        format!("{}#{bank}", explicit_id("source-bank", from, to, text))
    };
    for (id, ends, text) in [
        (imported(source, kept, text), [item, kept], text),
        (imported("x", "y", text), [item, peer], text),
        (imported(kept, peer, kept_text), [kept, peer], kept_text),
    ] {
        link_as(s, bank, &id, ends, text);
        conflict(s, bank, &id);
    }
    let gone = imported(peer, source, text);
    link_as(s, bank, &gone, [peer, item], text);
    conflict(s, bank, &gone);
    assert!(s.delete_assoc_edge(bank, &gone).expect("delete edge"));

    for (ends, text) in [([item, kept], text), ([kept, peer], kept_text)] {
        s.reinforce_assoc_edge(bank, ends[0], ends[1], 1_000, 0.5)
            .expect("reinforce");
        s.record_audit_event(
            bank,
            "import_force",
            Some(&coactivation_id(bank, ends[0], ends[1])),
            "agent",
            &json!({"reason": text, "source": "import"}),
        )
        .expect("forced import audit");
    }
    let pruned = coactivation_id(bank, item, kept);
    assert!(s.delete_assoc_edge(bank, &pruned).expect("prune"));
}

/// Every note one item can carry, ending with its discard.
pub(crate) fn annotate<S: Store + HygieneStore>(s: &S, bank: &str, item: &str, text: &str) {
    s.set_hygiene_flag(bank, item, Some(text), "agent", AT)
        .expect("flag");
    s.insert_hygiene_log(&HygieneLogEntry {
        id: unique("hlg"),
        bank_id: bank.into(),
        item_id: item.into(),
        noise_score: Some(0.5),
        action: "discard".into(),
        actor: "agent".into(),
        confirmed: true,
        dry_run: false,
        detail: json!({"result": "discarded", "reason": text, "note": text}),
        created_at: AT.into(),
    })
    .expect("hygiene log");
    for (operation, detail) in [
        ("validate_attest", json!({"action": "attest", "note": text})),
        ("validate_attest", json!({"note": format!("{text}\0")})),
        ("import_force", json!({"reason": text, "source": "import"})),
    ] {
        s.record_audit_event(bank, operation, Some(item), "agent", &detail)
            .expect("audit");
    }
    s.discard_item(bank, item, text, AT, "agent")
        .expect("discard");
}

fn conflict(s: &impl SyncStore, bank: &str, edge: &str) {
    s.conflict_insert(&SyncConflictRow {
        bank_id: bank.into(),
        entity_kind: "assoc_edge".into(),
        entity_id: edge.into(),
        winner_mutation_id: format!("local:{edge}"),
        loser_mutation_id: unique("mutation"),
        winner_transaction_time: AT.into(),
        loser_transaction_time: AT.into(),
        winner_device_id: "dev-1".into(),
        loser_device_id: "dev-2".into(),
        created_at: AT.into(),
    })
    .expect("conflict");
}

/// Text that an id, a bank name, or a note can hold and that a pattern, a quoted
/// literal, or the edge id format treats in a special way.
pub(crate) fn special_parts() -> Vec<String> {
    ["\u{1f}", "%", "_", "*", "?", "[", "'", "\"", "\\"]
        .map(str::to_owned)
        .into_iter()
        .chain(["long".repeat(60)])
        .collect()
}

/// Write a marker into every note about the subject's records, and another one
/// into the notes about a record of a different subject. The bank name, the item
/// ids, and the notes all hold `part`.
pub(crate) fn seed_notes<S>(s: &S, part: &str) -> Notes
where
    S: Store + HygieneStore + SyncStore + BeliefStore,
{
    let notes = Notes {
        bank: format!("{}{part}", unique("bank")),
        subject: unique("subj"),
        belief: unique("belief"),
        erased: unique("erased-note"),
        kept: unique("kept-note"),
        removed: unique("removed-note"),
    };
    let around = |marker: &str| format!("{marker}{part}{marker}");
    let (bank, text, kept_text) = (
        notes.bank.as_str(),
        &around(&notes.erased),
        &around(&notes.kept),
    );
    let staying = unique("subj-kept");
    // The ids sort as peer, item, kept, so the item is the first endpoint of one
    // edge id and the second endpoint of another.
    let id = |name: &str| format!("{}{part}x{part}", unique(name));
    let [source, prior, fixed] = ["item", "prior", "fixed"].map(id);
    let item = format!("{source}#{bank}");
    let [hub, kept, peer] = ["hub", "kept", "a-peer"].map(id);
    // The hub derives from the subject's item, so it goes with it.
    let sourced = |id: &str, subject: &str, reference: &str| {
        let mut item = memory_item(bank, id, subject);
        item.source_ref = Some(reference.into());
        item
    };
    for (id, subject, reference) in [
        (&item, notes.subject.as_str(), text),
        (&prior, &notes.subject, text),
        (&hub, &staying, text),
        (&kept, &staying, kept_text),
        (&peer, &staying, kept_text),
    ] {
        s.create_memory_item(&sourced(id, subject, reference), "agent")
            .expect("item");
    }
    s.correct_item(&CorrectionSpec {
        bank_id: bank.into(),
        prior_item_id: prior,
        new_item: sourced(&fixed, &notes.subject, text),
        reason: text.clone(),
        actor: "agent".into(),
        timestamp: AT.into(),
    })
    .expect("correct");
    link_hub(s, bank, &hub, &item);

    // An edge that is still there, one that is already gone, and one whose
    // audit row names the other subject's item.
    conflict(s, bank, &link(s, bank, &item, &kept, text));
    let gone = link(s, bank, &peer, &item, text);
    assert!(s.delete_assoc_edge(bank, &gone).expect("delete edge"));
    s.record_audit_event(
        bank,
        "graph_link",
        Some(&kept),
        "agent",
        &json!({"source_id": item, "relationship": text}),
    )
    .expect("batch edge audit");
    conflict(s, bank, &link(s, bank, &kept, &peer, kept_text));
    let removed = link(s, bank, &kept, &peer, &around(&notes.removed));
    assert!(s.delete_assoc_edge(bank, &removed).expect("remove edge"));
    // A link no table holds, as a peer can name it, and a note about the bank.
    conflict(s, bank, &explicit_id("elsewhere", "x", "y", text));
    s.record_audit_event(
        bank,
        "assoc_reinforce",
        None,
        "agent",
        &json!({"note": kept_text}),
    )
    .expect("bank audit");
    import_links(s, bank, &source, [&item, &kept, &peer], [text, kept_text]);

    s.create_belief(&mk_belief(&notes.belief, bank, &notes.subject), "agent")
        .expect("belief");
    annotate(s, bank, &item, text);
    annotate(s, bank, &hub, text);
    annotate(s, bank, &kept, kept_text);
    notes
}

/// Insert audit rows about the subject's records whose detail is not a JSON
/// object, so it has no key to keep.
pub(crate) fn rows_without_an_object(notes: &Notes) -> String {
    let text = &notes.erased;
    [
        format!("not {text}"),
        format!("\"{text}\""),
        format!("[\"{text}\"]"),
        "[]".into(),
    ]
    .iter()
    .enumerate()
    .map(|(n, detail)| {
        format!(
            "INSERT INTO audit_events
               (id, bank_id, operation, item_id, actor, detail_json, created_at)
             SELECT 'no-object-{n}', bank_id, 'validate_attest', id, 'agent', '{detail}', created_at
             FROM items WHERE subject_id = '{}' LIMIT 1;",
            notes.subject
        )
    })
    .collect::<Vec<_>>()
    .concat()
}

/// Insert audit rows about records no table holds: the corrected belief of an
/// earlier erasure, a bank attribute, a link built for another bank, and an
/// operation this version does not know.
pub(crate) fn rows_about_no_stored_record(notes: &Notes) -> String {
    let text = &notes.erased;
    let link = explicit_id("elsewhere", "x", "y", text);
    [
        ("correct", "'a-belief-erased-earlier'", "reason"),
        ("correct", "NULL", "reason"),
        ("graph_link", &format!("'{link}'"), "relationship"),
        ("an_operation_added_later", "'a-record'", "note"),
    ]
    .iter()
    .enumerate()
    .map(|(n, (operation, item_id, key))| {
        format!(
            "INSERT INTO audit_events
               (id, bank_id, operation, item_id, actor, detail_json, created_at)
             SELECT 'no-record-{n}', bank_id, '{operation}', {item_id}, 'agent',
                    '{{\"{key}\":\"{text}\"}}', created_at
             FROM items WHERE subject_id = '{}' LIMIT 1;",
            notes.subject
        )
    })
    .collect::<Vec<_>>()
    .concat()
}
