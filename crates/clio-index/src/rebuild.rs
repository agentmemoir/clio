// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the backend-agnostic derived-index rebuild
//! sweep: dry-run costing plus confirmed dense/lexical re-derivation with
//! orphan cleanup.
//!
//! ## Owns
//! - `rebuild`: scope resolution, coverage costing, dense/lexical sweeps, and
//!   scope-honoring orphan cleanup over a `Store` + `IndexStore` pair
//!
//! ## Does not own
//! - Outbox processing or retry state (`worker`)
//! - Backend index SQL (`clio_store::IndexStore`)
//! - Embedding transport (`embed` / `http`)
//!
//! ## Boundary
//!
//! Changes to rebuild sweep policy should normally require changes here.
//! Changes to worker retry policy or backend SQL should not require changes here.
//!
//! The sweep is idempotent: dense vectors and lexical docs are derived state,
//! so re-deriving them is always safe. Dense re-derivation needs an embedder;
//! a lexical-only run works without one.

use crate::embed::{Embedder, embed_text, lexical_text};
use crate::report::{RebuildReport, RebuildTargets, RowLoss, classify_row_loss};
use clio_store::{IndexJob, IndexStore, Store, VectorSlot, is_purged_content};
use clio_types::{AmError, ErrorCode, MemoryItem};

/// Embed batch size used by rebuild sweeps.
pub const REBUILD_EMBED_BATCH: usize = 16;
/// Rebuild page size (visible items per sweep step).
pub const REBUILD_PAGE: usize = 200;

/// What one visible item yielded for a sweep.
#[derive(Debug)]
pub(crate) enum Fetched {
    /// The item opened; derive from it.
    Item(Box<MemoryItem>),
    /// No row: gone or invalidated while the sweep ran.
    Gone,
    /// The row exists but its content cannot be opened.
    Lost(RowLoss),
}

/// Row-loss totals for one sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct RowCounts {
    pub(crate) unreadable: u64,
    pub(crate) erased: u64,
}

impl RowCounts {
    /// Count one lost row.
    pub(crate) fn record(&mut self, loss: RowLoss) {
        match loss {
            RowLoss::Unreadable => self.unreadable += 1,
            RowLoss::Erased => self.erased += 1,
        }
    }
}

/// Rebuild derived indexes for `bank` (or every indexable bank when `None`).
///
/// `dry_run=true` reports scope and gap counts without writing. A mutating run
/// requires `confirm=true`. A dense target needs an embedder; when none is
/// configured the run fails closed rather than silently skipping dense rows.
/// Orphan cleanup runs once per call, restricted to `bank` when one is given.
///
/// # Errors
/// Missing/empty bank, refused confirmation, missing embedder for a dense
/// target, embed failures, or storage failures.
pub fn rebuild(
    store: &dyn Store,
    index: &dyn IndexStore,
    embedder: Option<&dyn Embedder>,
    bank: Option<&str>,
    targets: RebuildTargets,
    dry_run: bool,
    confirm: bool,
) -> Result<RebuildReport, AmError> {
    if let Some(b) = bank
        && b.is_empty()
    {
        return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
    }
    if !dry_run && !confirm {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "mutating rebuild requires confirm=true (or dry_run=true for a report)",
        ));
    }
    let wants_dense = matches!(targets, RebuildTargets::Dense | RebuildTargets::All);
    if !dry_run && wants_dense && embedder.is_none() {
        return Err(AmError::new(
            ErrorCode::ConfigCorrupt,
            "dense rebuild requires an embedding sidecar (set embed.url); \
             run a lexical-only rebuild without it",
        ));
    }
    let banks: Vec<String> = match bank {
        Some(b) => vec![b.to_owned()],
        None => index.indexable_banks()?,
    };
    let mut report = RebuildReport {
        bank: bank.map(str::to_owned),
        dry_run,
        ..RebuildReport::default()
    };
    for scope in &banks {
        let coverage = index.index_coverage(Some(scope))?;
        report.indexable_items += coverage.indexable_items;
        report.dense_missing += coverage.indexable_items.saturating_sub(coverage.dense_rows);
        report.lexical_missing += coverage
            .indexable_items
            .saturating_sub(coverage.lexical_rows);
        if dry_run {
            continue;
        }
        let mut counts = None;
        if wants_dense && let Some(embedder) = embedder {
            let (applied, swept) = sweep_dense(store, index, embedder, scope)?;
            report.dense_applied += applied;
            counts = Some(swept);
        }
        if matches!(targets, RebuildTargets::Lexical | RebuildTargets::All) {
            let (applied, swept) = sweep_lexical(store, index, scope, embedder.is_none())?;
            report.lexical_applied += applied;
            // Both sweeps visit the same rows, so a loss is counted once.
            counts = Some(swept);
        }
        if let Some(swept) = counts {
            report.unreadable += swept.unreadable;
            report.erased += swept.erased;
        }
    }
    // Orphan cleanup runs once per call and never exceeds the requested scope:
    // a bank-scoped reindex must not delete derived rows of other banks, and a
    // whole-store run sweeps globally exactly once.
    if !dry_run {
        report.orphans_removed = index.cleanup_orphans(bank)?;
    }
    Ok(report)
}

/// Re-derive dense vectors + lexical docs for every visible indexable item.
fn sweep_dense(
    store: &dyn Store,
    index: &dyn IndexStore,
    embedder: &dyn Embedder,
    bank: &str,
) -> Result<(u64, RowCounts), AmError> {
    let mut applied = 0_u64;
    let mut counts = RowCounts::default();
    for_each_visible_page(index, bank, |ids| {
        let mut pairs = Vec::with_capacity(ids.len());
        for id in ids {
            let job = queued_job(index, bank, id)?;
            match fetch_indexable_item(store, bank, id)? {
                Fetched::Item(item) => {
                    if let Some(text) = embed_text(&item) {
                        pairs.push((item, text, job));
                    }
                }
                Fetched::Gone => {}
                Fetched::Lost(loss) => counts.record(loss),
            }
        }
        for chunk in pairs.chunks(REBUILD_EMBED_BATCH) {
            let texts: Vec<String> = chunk.iter().map(|(_, t, _)| t.clone()).collect();
            let vectors = embed_and_validate(embedder, &texts)?;
            for ((item, _, job), vector) in chunk.iter().zip(vectors) {
                let write = store.upsert_vector(&VectorSlot {
                    item_id: item.id.clone(),
                    bank_id: bank.to_owned(),
                    model_id: embedder.model_id(),
                    embedding: vector,
                });
                if !written(store, item, write, &mut counts)? {
                    continue;
                }
                finish_swept(store, index, job.as_ref(), item)?;
                applied += 1;
            }
        }
        Ok(())
    })?;
    Ok((applied, counts))
}

/// Re-derive lexical docs for every visible indexable item.
///
/// `whole_job` says that the lexical doc is all a queued job needs. With an
/// embedder it is not, so the row stays: it may be the only record that the
/// item still needs a vector.
fn sweep_lexical(
    store: &dyn Store,
    index: &dyn IndexStore,
    bank: &str,
    whole_job: bool,
) -> Result<(u64, RowCounts), AmError> {
    let mut applied = 0_u64;
    let mut counts = RowCounts::default();
    for_each_visible_page(index, bank, |ids| {
        for id in ids {
            let job = if whole_job {
                queued_job(index, bank, id)?
            } else {
                None
            };
            match fetch_indexable_item(store, bank, id)? {
                Fetched::Item(item) => {
                    if let Some(text) = lexical_text(&item) {
                        let write = index.put_lexical_doc(bank, id, &text);
                        if !written(store, &item, write, &mut counts)? {
                            continue;
                        }
                        finish_swept(store, index, job.as_ref(), &item)?;
                        applied += 1;
                    }
                }
                Fetched::Gone => {}
                Fetched::Lost(loss) => counts.record(loss),
            }
        }
        Ok(())
    })?;
    Ok((applied, counts))
}

/// Whether `write` stored a derived row of `item`. The store refuses the row when
/// an erasure removed the item's content after this sweep read it, and then the
/// item is counted as lost, as if the erasure had come first. Any other refusal is
/// returned.
fn written(
    store: &dyn Store,
    item: &MemoryItem,
    write: Result<(), AmError>,
    counts: &mut RowCounts,
) -> Result<bool, AmError> {
    let Err(refusal) = write else {
        return Ok(true);
    };
    match fetch_indexable_item(store, &item.bank_id, &item.id)? {
        Fetched::Item(_) => Err(refusal),
        Fetched::Gone => Ok(false),
        Fetched::Lost(loss) => {
            counts.record(loss);
            Ok(false)
        }
    }
}

/// The item's queued job, whatever its attempts. Read it before the item, so an
/// update that lands during the sweep keeps its row.
fn queued_job(index: &dyn IndexStore, bank: &str, id: &str) -> Result<Option<IndexJob>, AmError> {
    index.pending_index_job(bank, id, None, u32::MAX)
}

/// Finish one swept item. Without a job there is no version to check, so the
/// item's content is checked instead.
fn finish_swept(
    store: &dyn Store,
    index: &dyn IndexStore,
    job: Option<&IndexJob>,
    swept: &MemoryItem,
) -> Result<(), AmError> {
    if let Some(job) = job
        && index.finish_index_job(job)?
    {
        return Ok(());
    }
    requeue_if_changed(store, index, swept)
}

/// Queue the item again if `indexed` no longer has its current text.
///
/// Call this after the index write, when no queue row matched. Another pass may
/// have indexed an update and removed the row while this pass held older text,
/// and then this pass wrote last. That update was committed before this read.
/// Equal text queues nothing, so two passes cannot queue work for each other.
pub(crate) fn requeue_if_changed(
    store: &dyn Store,
    index: &dyn IndexStore,
    indexed: &MemoryItem,
) -> Result<(), AmError> {
    let texts = |item: &MemoryItem| (embed_text(item), lexical_text(item));
    if let Fetched::Item(now) = fetch_indexable_item(store, &indexed.bank_id, &indexed.id)?
        && texts(&now) != texts(indexed)
    {
        index.enqueue_index_job(&indexed.bank_id, &indexed.id)?;
    }
    Ok(())
}

/// Fetch one item for indexing: `Gone` when it vanished, `Lost` when its
/// content cannot be opened, and the item itself when it opened.
///
/// A lost row is counted, never retried and never fatal. That covers a legacy
/// opaque envelope, a content version this build cannot read, a damaged
/// ciphertext, and a crypto-shredded subject. A derived row whose stored content
/// an erasure purged is lost as erased. A broken backend still errors.
pub(crate) fn fetch_indexable_item(
    store: &dyn Store,
    bank: &str,
    id: &str,
) -> Result<Fetched, AmError> {
    match store.get_memory_item(bank, id) {
        Ok(Some(item)) => Ok(Fetched::Item(Box::new(item))),
        Ok(None) => Ok(Fetched::Gone),
        Err(e) => match classify_row_loss(&e) {
            Some(RowLoss::Unreadable) if is_purged_content(store, bank, id, &e)? => {
                Ok(Fetched::Lost(RowLoss::Erased))
            }
            Some(loss) => Ok(Fetched::Lost(loss)),
            None => Err(e),
        },
    }
}

/// Embed one batch, failing closed on any dimension drift before storage sees it.
fn embed_and_validate(embedder: &dyn Embedder, texts: &[String]) -> Result<Vec<Vec<f32>>, AmError> {
    let vectors = embedder.embed_batch(texts)?;
    for (i, vector) in vectors.iter().enumerate() {
        if vector.len() != embedder.dims() {
            return Err(AmError::new(
                ErrorCode::OutOfRange,
                format!(
                    "embed model {} returned {} dims for input {i}; expected {} \
                     (dim mismatch fails closed; re-configure embed.dims and rebuild)",
                    embedder.model_id(),
                    vector.len(),
                    embedder.dims()
                ),
            ));
        }
    }
    Ok(vectors)
}

/// Invoke `f` once per page of visible indexable item IDs, fetching pages
/// lazily so a rebuild sweep never buffers a whole bank in memory.
fn for_each_visible_page(
    index: &dyn IndexStore,
    bank: &str,
    mut f: impl FnMut(&[String]) -> Result<(), AmError>,
) -> Result<(), AmError> {
    let total = index.count_indexable_items(bank)?;
    let mut offset = 0_usize;
    while offset < total as usize {
        let ids = index.indexable_items(bank, REBUILD_PAGE, offset)?;
        if ids.is_empty() {
            break;
        }
        offset += ids.len();
        f(&ids)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "rebuild_tests.rs"]
mod rebuild_tests;

#[cfg(test)]
#[path = "rebuild_embed_tests.rs"]
mod rebuild_embed_tests;
