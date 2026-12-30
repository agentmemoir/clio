// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the authorized belief-context correction on
//! both storage backends: the single mutation path for a stored belief's
//! `context` outside creation, audited atomically.
//!
//! ## Owns
//! - `SqliteStore::correct_belief_context` and its Postgres counterpart: the
//!   transactional row update, its monotonic change stamp, the `context_as_of`
//!   effective-time stamp, and its hash-only audit row
//! - The same write for the context a peer sent, when that is the greater one
//!
//! ## Does not own
//! - Create/append persistence and their gate (`sqlite_belief`,
//!   `postgres_belief`, `belief_tx`)
//! - The shared sealing, opening, and telemetry helpers (`belief_store`)
//! - Which of two contexts is the greater one (`belief_context_order`)
//!
//! ## Boundary
//!
//! Changes to what a correction writes should normally require changes here.
//! Changes to belief creation or append semantics should not.
//!
//! Keep this module focused on the audited correction operation.

use crate::belief_store::belief_context_order::{
    ContextMerge, RankedContext, context_corrected_at, context_stamp, merge_contexts,
};
use crate::belief_store::{
    belief_context_correction_detail, carried_belief_context, open_belief_context,
    seal_belief_context, unique_entry_id, validate_belief_context_correction,
};
use crate::dek::DekProvider;
use crate::item_persist::shredded_subject_err;
use crate::migrate::{IntoAmError, now_iso, now_iso8601, stamp_instant};
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::{
    locked_row_tx, subject_is_shredded_postgres_tx, subject_slot_postgres,
};
use crate::send_queue::later_second;
use crate::sqlite::SqliteStore;
use crate::subject_slot::{begin_subject_write, subject_is_shredded_sqlite, subject_slot_sqlite};
use clio_types::AmError;

/// The stored subject, context, context stamp, creation and change stamp of one belief.
type StoredRow = (String, Option<String>, Option<String>, String, String);

/// Where a context that is to be written comes from.
#[derive(Clone, Copy)]
enum Source {
    /// It is corrected here, now.
    Here,
    /// A peer holds it, and it was corrected there at this instant, or never.
    Peer(Option<i64>),
}

impl Source {
    /// The context the row holds. A correction made here replaces it whether or
    /// not it opens; a peer's is compared with it, so it must open.
    fn open_held(
        self,
        kms: &dyn DekProvider,
        belief_id: &str,
        cipher: Option<&str>,
    ) -> Result<Option<String>, AmError> {
        match self {
            Source::Here => open_belief_context(kms, belief_id, cipher),
            Source::Peer(_) => carried_belief_context(kms, belief_id, cipher),
        }
    }
}

/// The context a row holds before a write.
struct Held {
    text: Option<String>,
    corrected: Option<i64>,
}

impl Held {
    /// Whether `text` is written, when it then counts as corrected, and how the
    /// two contexts merged. A correction made here is at least one second after
    /// the one it replaces, so it is the greater context on every node.
    fn meet(&self, text: &str, from: Source, now: &str) -> (bool, Option<i64>, ContextMerge) {
        match from {
            Source::Here => {
                let after = self.corrected.map(|at| at.saturating_add(1_000));
                (true, after.max(stamp_instant(now)), ContextMerge::Agreed)
            }
            Source::Peer(corrected) => {
                let held = self.text.as_deref().map(|text| RankedContext {
                    corrected: self.corrected,
                    text,
                });
                let (replaces, merge) = merge_contexts(held, RankedContext { corrected, text });
                (replaces, corrected, merge)
            }
        }
    }
}

/// The reason in the audit row of a context a peer sent.
const PEER_REASON: &str = "sync: replicated authorized belief context correction";

impl SqliteStore {
    /// Authorized belief-context correction on SQLite: the only
    /// mutation path for a stored belief's context outside creation; the audit
    /// row carries no confidence because a correction observes nothing.
    /// Inherent method: the per-backend `BeliefStore` impl blocks own the
    /// create/append SQL surface.
    ///
    /// # Errors
    /// Validation, missing-belief, crypto, or storage failures.
    pub fn correct_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        new_context: &str,
        reason: &str,
        actor: &str,
    ) -> Result<(), AmError> {
        let from = Source::Here;
        self.write_belief_context(bank_id, belief_id, new_context, reason, actor, from)
            .map(|_| ())
    }

    /// Merge the context a peer holds, corrected there at `corrected`, or never.
    /// The held context is read in the transaction that replaces it, so a
    /// correction made here in the meantime takes part.
    pub(crate) fn merge_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        context: &str,
        corrected: Option<i64>,
        actor: &str,
    ) -> Result<ContextMerge, AmError> {
        let from = Source::Peer(corrected);
        self.write_belief_context(bank_id, belief_id, context, PEER_REASON, actor, from)
    }

    fn write_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        new_context: &str,
        reason: &str,
        actor: &str,
        from: Source,
    ) -> Result<ContextMerge, AmError> {
        use rusqlite::{OptionalExtension, params};
        validate_belief_context_correction(bank_id, belief_id, new_context, reason, actor)?;
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "belief correct begin")?;
            let row: Option<StoredRow> = tx
                .query_row(
                    "SELECT subject_id, context_cipher, context_as_of, created_at,
                            COALESCE(updated_at, created_at)
                     FROM beliefs WHERE id = ?1 AND bank_id = ?2",
                    params![belief_id, bank_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .am("belief correct lookup")?;
            let (subject_id, prior_cipher, prior_as_of, created_at, held_stamp) =
                row.ok_or_else(|| crate::belief_tx::belief_not_found(belief_id))?;
            let held = Held {
                text: from.open_held(self.kms().as_ref(), belief_id, prior_cipher.as_deref())?,
                corrected: context_corrected_at(prior_as_of.as_deref(), &created_at),
            };
            // Hash-only prior/new stats: the prior sealed cipher never
            // enters the audit row, so the prior context is unrecoverable.
            let detail =
                belief_context_correction_detail(held.text.as_deref(), new_context, reason);
            // A correction records no key row, so the marker is read here.
            if subject_is_shredded_sqlite(&tx, bank_id, &subject_id)? {
                return Err(shredded_subject_err());
            }
            let stamp = now_iso8601();
            let (replaces, corrected, merge) = held.meet(new_context, from, &stamp);
            if !replaces {
                return Ok(merge);
            }
            let effective = context_stamp(corrected, &created_at);
            let slot = subject_slot_sqlite(&tx, bank_id, &subject_id)?;
            let new_cipher =
                seal_belief_context(self.kms().as_ref(), belief_id, &slot, Some(new_context))?
                    .expect("sealing a present context yields a cipher");
            // A correction is a change the change feed must see: bump the row's
            // change stamp so peers replicate the corrected context (the ISO
            // stamp keeps the same ordering axis as the confidence-entry times).
            // MAX keeps the bump monotonic — an appended entry with an older
            // `as_of` must never move the stamp (and the feed selection) back.
            // It is never behind the correction, or a peer would not take that; a
            // creation time says nothing about when the row changed.
            let changed = corrected.map_or(stamp.as_str(), |_| stamp.as_str().max(&effective));
            tx.execute(
                "UPDATE beliefs SET context_cipher = ?1,
                        updated_at = MAX(COALESCE(updated_at, created_at), ?2),
                        context_as_of = ?3
                 WHERE id = ?4 AND bank_id = ?5",
                params![new_cipher, changed, effective, belief_id, bank_id],
            )
            .am("belief context correction")?;
            let ts = now_iso();
            tx.execute(
                "INSERT INTO audit_events (
                    id, bank_id, operation, item_id, epistemic_kind, confidence,
                    actor, detail_json, created_at
                 ) VALUES (?1, ?2, 'correct', ?3, 'belief', NULL, ?4, ?5, ?6)",
                params![
                    format!("audit-{belief_id}-ctx-{}", unique_entry_id(belief_id, &ts)),
                    bank_id,
                    belief_id,
                    actor,
                    detail,
                    ts
                ],
            )
            .am("belief context audit insert")?;
            // A stamp that did not move may name a record a push has read.
            let queue = if later_second(changed, &held_stamp) {
                crate::send_queue_sqlite::queue_if_passed
            } else {
                crate::send_queue_sqlite::queue_unmoved
            };
            queue(&tx, bank_id, "belief", belief_id, actor)?;
            tx.commit().am("belief correct commit")?;
            Ok(merge)
        })
    }
}

impl PostgresStore {
    /// Postgres counterpart of [`SqliteStore::correct_belief_context`].
    ///
    /// # Errors
    /// Validation, missing-belief, crypto, or storage failures.
    pub fn correct_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        new_context: &str,
        reason: &str,
        actor: &str,
    ) -> Result<(), AmError> {
        let from = Source::Here;
        self.write_belief_context(bank_id, belief_id, new_context, reason, actor, from)
            .map(|_| ())
    }

    /// Postgres counterpart of [`SqliteStore::merge_belief_context`].
    pub(crate) fn merge_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        context: &str,
        corrected: Option<i64>,
        actor: &str,
    ) -> Result<ContextMerge, AmError> {
        let from = Source::Peer(corrected);
        self.write_belief_context(bank_id, belief_id, context, PEER_REASON, actor, from)
    }

    fn write_belief_context(
        &self,
        bank_id: &str,
        belief_id: &str,
        new_context: &str,
        reason: &str,
        actor: &str,
        from: Source,
    ) -> Result<ContextMerge, AmError> {
        validate_belief_context_correction(bank_id, belief_id, new_context, reason, actor)?;
        self.with_client(|client| {
            let mut tx = client.transaction().am("belief correct begin")?;
            // An erasure holds the subject lock while it rewrites belief rows,
            // so the subject lock is taken before the row lock.
            let row: Option<StoredRow> = locked_row_tx(
                &mut tx,
                "beliefs",
                bank_id,
                belief_id,
                "SELECT subject_id, context_cipher, context_as_of, created_at,
                        COALESCE(updated_at, created_at)
                 FROM beliefs WHERE id = $1 AND bank_id = $2 FOR UPDATE",
            )?
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)));
            let (subject_id, prior_cipher, prior_as_of, created_at, held_stamp) =
                row.ok_or_else(|| crate::belief_tx::belief_not_found(belief_id))?;
            let held = Held {
                text: from.open_held(self.kms().as_ref(), belief_id, prior_cipher.as_deref())?,
                corrected: context_corrected_at(prior_as_of.as_deref(), &created_at),
            };
            // Hash-only prior/new stats: the prior sealed cipher never
            // enters the audit row, so the prior context is unrecoverable.
            let detail =
                belief_context_correction_detail(held.text.as_deref(), new_context, reason);
            // A correction records no key row, so the marker is read here.
            if subject_is_shredded_postgres_tx(&mut tx, bank_id, &subject_id)? {
                return Err(shredded_subject_err());
            }
            let stamp = now_iso8601();
            let (replaces, corrected, merge) = held.meet(new_context, from, &stamp);
            if !replaces {
                return Ok(merge);
            }
            let effective = context_stamp(corrected, &created_at);
            let slot = subject_slot_postgres(&mut tx, bank_id, &subject_id)?;
            let new_cipher =
                seal_belief_context(self.kms().as_ref(), belief_id, &slot, Some(new_context))?
                    .expect("sealing a present context yields a cipher");
            // A correction is a change the change feed must see: bump the row's
            // change stamp so peers replicate the corrected context (the ISO
            // stamp keeps the same ordering axis as the confidence-entry times).
            // GREATEST keeps the bump monotonic — an appended entry with an
            // older `as_of` must never move the stamp (and the feed selection)
            // back.
            // It is never behind the correction, or a peer would not take that; a
            // creation time says nothing about when the row changed.
            let changed = corrected.map_or(stamp.as_str(), |_| stamp.as_str().max(&effective));
            tx.execute(
                "UPDATE beliefs SET context_cipher = $1,
                        updated_at = GREATEST(COALESCE(updated_at, created_at), $2),
                        context_as_of = $3
                 WHERE id = $4 AND bank_id = $5",
                &[&new_cipher, &changed, &effective, &belief_id, &bank_id],
            )
            .am("belief context correction")?;
            let ts = now_iso();
            tx.execute(
                "INSERT INTO audit_events (
                    id, bank_id, operation, item_id, epistemic_kind, confidence,
                    actor, detail_json, created_at
                 ) VALUES ($1, $2, 'correct', $3, 'belief', NULL, $4, $5, $6)",
                &[
                    &format!("audit-{belief_id}-ctx-{}", unique_entry_id(belief_id, &ts)),
                    &bank_id,
                    &belief_id,
                    &actor,
                    &detail,
                    &ts,
                ],
            )
            .am("belief context audit insert")?;
            let queue = if later_second(changed, &held_stamp) {
                crate::send_queue_postgres::queue_if_passed
            } else {
                crate::send_queue_postgres::queue_unmoved
            };
            queue(&mut tx, bank_id, "belief", belief_id, actor)?;
            tx.commit().am("belief correct commit")?;
            Ok(merge)
        })
    }
}

#[cfg(test)]
#[path = "belief_context_correct_tests.rs"]
mod belief_context_correct_tests;
