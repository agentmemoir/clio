// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres atomic discrete correction
//! (`correct_item`): one transaction closing the prior assertion and inserting
//! the corrected one with lineage links and `correct` telemetry rows.
//!
//! ## Owns
//! - `correct_item_impl` Postgres SQL (prior close + corrected insert + audit)
//! - The correction-path stored-subject comparison (move refusal)
//!
//! ## Does not own
//! - Reason masking and continuous routing (`clio-compliance`)
//! - SQLite correction SQL (see `sqlite_correct`)
//!
//! ## Boundary
//!
//! Changes to Postgres correction SQL should normally require changes here.
//! Changes to the correction contract should not require changes here.
//!
//! Keep this module focused on the Postgres discrete correction.

use crate::audit_model::{CorrectionOutcome, CorrectionSpec};
use crate::distilled_source_guard::share_unit_writes;
use crate::distilled_unit::replacement_source_ref;
use crate::item_persist::{refuse_purged_content, require_actor, seal_dual};
use crate::migrate::{IntoAmError, close_stamp, closed_valid_until, refuse_close_before_start};
use crate::postgres::PostgresStore;
use crate::postgres_subject_slot::record_subject_key_postgres;
use clio_types::{AmError, ErrorCode, MemoryItem};

impl PostgresStore {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn correct_item_impl(
        &self,
        spec: &CorrectionSpec,
    ) -> Result<CorrectionOutcome, AmError> {
        if spec.bank_id.is_empty() || spec.prior_item_id.is_empty() || spec.reason.trim().is_empty()
        {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "bank_id, prior item id, and a non-empty reason are required",
            ));
        }
        require_actor(&spec.actor)?;
        spec.new_item.validate()?;
        let category = spec.new_item.category.map(|c| c.as_str().to_owned());
        let episodic_type = spec.new_item.episodic_type.map(|t| t.as_str().to_owned());
        let source_type = spec.new_item.source_type.map(|s| s.as_str().to_owned());
        let kind = spec.new_item.kind.as_str().to_owned();
        let epistemic = spec.new_item.epistemic_kind.as_str().to_owned();
        let ts = spec.timestamp.clone();
        let close_detail = audit_detail(
            &spec.new_item,
            &spec.new_item.id,
            &spec.reason,
            "corrected_by",
        );
        let new_detail = audit_detail(
            &spec.new_item,
            &spec.prior_item_id,
            &spec.reason,
            "corrects_item_id",
        );
        self.with_client(|client| {
            let mut tx = client.transaction().am("correct begin")?;
            let new_item = &spec.new_item;
            let key = self.subject_key(&mut tx, &new_item.bank_id, &new_item.subject_id)?;
            let cipher = seal_dual(self.kms().as_ref(), &new_item.id, &key.slot, new_item)?;
            // An erasure of another subject purges this row under a row lock
            // only, so the row is locked before its content is read. The bank lock
            // makes that erasure wait for the copy it has to purge too.
            share_unit_writes(&mut tx, &spec.bank_id)?;
            let prior = tx
                .query_opt(
                    "SELECT discarded_at, tx_until, subject_id, tx_from, valid_from, \
                     content_ciphertext, valid_until, source_ref FROM items \
                     WHERE id = $1 AND bank_id = $2 FOR UPDATE",
                    &[&spec.prior_item_id, &spec.bank_id],
                )
                .am("correct prior lookup")?;
            let Some(row) = prior else {
                return Err(AmError::new(
                    ErrorCode::ItemNotFound,
                    format!("item `{}` not found in bank", spec.prior_item_id),
                ));
            };
            let discarded: Option<String> = row.get(0);
            let tx_until: Option<String> = row.get(1);
            let prior_subject: Option<String> = row.get(2);
            let prior_from: String = row.get(3);
            if discarded.is_some() {
                return Err(AmError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "item `{}` is discarded and cannot be corrected",
                        spec.prior_item_id
                    ),
                ));
            }
            if tx_until.is_some() {
                return Ok(already_superseded(spec));
            }
            // The subject anchors the DEK and erasure scope: corrections may
            // not re-point an item to another subject. A NULL stored subject
            // also mismatches and is rejected before any mutation.
            if prior_subject.as_deref() != Some(spec.new_item.subject_id.as_str()) {
                return Err(crate::item_persist::subject_immutable_err(
                    &spec.prior_item_id,
                ));
            }
            refuse_purged_content(&spec.prior_item_id, row.get(5))?;
            refuse_close_before_start(&spec.prior_item_id, row.get(4), &spec.timestamp)?;
            let stored: Option<String> = row.get(6);
            let end = closed_valid_until(row.get(4), stored.as_deref(), &spec.timestamp);
            let source_ref =
                replacement_source_ref(row.get(7), spec.new_item.source_ref.as_deref());
            let close = close_stamp(&prior_from, &spec.timestamp);
            let n = tx
                .execute(
                    "UPDATE items
                     SET valid_until = $1, tx_until = $2, superseded_by_id = $3, updated_at = $6
                     WHERE id = $4 AND bank_id = $5 AND tx_until IS NULL",
                    &[
                        &end,
                        &close,
                        &spec.new_item.id,
                        &spec.prior_item_id,
                        &spec.bank_id,
                        &spec.timestamp,
                    ],
                )
                .am("correct prior close")?;
            if n == 0 {
                // Lost a concurrent supersession race; nothing was written.
                return Ok(already_superseded(spec));
            }
            record_subject_key_postgres(
                &mut tx,
                &new_item.bank_id,
                &new_item.subject_id,
                &key.dek_ref,
                &new_item.created_at,
            )?;
            crate::postgres_memory::map_pg_item_insert(tx.execute(
                "INSERT INTO items (
                        id, bank_id, kind, category, episodic_type, epistemic_kind, source_type,
                        confidence, admission_score, source_ref, content_ciphertext, subject_id,
                        valid_from, valid_until, tx_from, tx_until, corrects_item_id,
                        created_at, updated_at, task_id
                     ) VALUES (
                        $1, $2, $3, $4, $5, $6, $7,
                        $8::float8, $9::text::numeric, $10, $11, $12,
                        $13, $14, $15, $16, $17, $18, $19,
                        (SELECT task_id FROM items WHERE id = $17 AND bank_id = $2)
                     )",
                &[
                    &spec.new_item.id,
                    &spec.new_item.bank_id,
                    &kind,
                    &category,
                    &episodic_type,
                    &epistemic,
                    &source_type,
                    &spec.new_item.confidence,
                    &spec.new_item.admission_score.map(|v| v.to_string()),
                    &source_ref,
                    &cipher,
                    &spec.new_item.subject_id,
                    &spec.new_item.valid_from,
                    &spec.new_item.valid_until,
                    &spec.new_item.tx_from,
                    &spec.new_item.tx_until,
                    &spec.prior_item_id,
                    &spec.new_item.created_at,
                    &spec.new_item.updated_at,
                ],
            ))?;
            insert_correct_audit(
                &mut tx,
                &format!("audit-corrected-{}-{ts}", spec.prior_item_id),
                spec,
                &spec.prior_item_id,
                &spec.actor,
                &close_detail,
            )?;
            insert_correct_audit(
                &mut tx,
                &format!("audit-correct-{}-{ts}", spec.new_item.id),
                spec,
                &spec.new_item.id,
                &spec.actor,
                &new_detail,
            )?;
            crate::postgres_index::enqueue_index_pending_tx(
                &mut tx,
                &spec.bank_id,
                &spec.new_item.id,
            )?;
            for id in [&spec.prior_item_id, &spec.new_item.id] {
                crate::send_queue_postgres::queue_if_passed(
                    &mut tx,
                    &spec.bank_id,
                    "item",
                    id,
                    &spec.actor,
                )?;
            }
            tx.commit().am("correct commit")?;
            Ok(CorrectionOutcome {
                prior_item_id: spec.prior_item_id.clone(),
                new_item_id: spec.new_item.id.clone(),
                already_superseded: false,
            })
        })
    }
}

fn already_superseded(spec: &CorrectionSpec) -> CorrectionOutcome {
    CorrectionOutcome {
        prior_item_id: spec.prior_item_id.clone(),
        new_item_id: spec.new_item.id.clone(),
        already_superseded: true,
    }
}

/// `correct` audit detail: the reason plus the lineage pointer under `key`,
/// merged with PII-safe context presence/length/hash (never the raw value).
fn audit_detail(item: &MemoryItem, other_id: &str, reason: &str, key: &str) -> String {
    let mut detail = serde_json::json!({ key: other_id, "reason": reason });
    if let (Some(fields), serde_json::Value::Object(stats)) = (
        detail.as_object_mut(),
        crate::item_persist::context_stats(item),
    ) {
        fields.extend(stats);
    }
    detail.to_string()
}

fn insert_correct_audit(
    tx: &mut postgres::Transaction<'_>,
    audit_id: &str,
    spec: &CorrectionSpec,
    item_id: &str,
    actor: &str,
    detail: &str,
) -> Result<(), AmError> {
    let category = spec.new_item.category.map(|c| c.as_str().to_owned());
    let epistemic = spec.new_item.epistemic_kind.as_str().to_owned();
    let binds: Vec<&(dyn postgres::types::ToSql + Sync)> = vec![
        &audit_id,
        &spec.bank_id,
        &item_id,
        &category,
        &epistemic,
        &spec.new_item.confidence,
        &spec.new_item.admission_score,
        &actor,
        &detail,
        &spec.timestamp,
    ];
    tx.execute(
        "INSERT INTO audit_events (
            id, bank_id, operation, item_id, category, epistemic_kind,
            confidence, admission_score, actor, detail_json, created_at
         ) VALUES ($1, $2, 'correct', $3, $4, $5, $6::float8, $7::float8, $8, $9, $10)",
        &binds,
    )
    .am("correct audit insert")?;
    Ok(())
}

#[cfg(test)]
#[path = "postgres_correct_tests.rs"]
mod postgres_correct_tests;
