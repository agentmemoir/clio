// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the dense/lexical index-maintenance contract
//! shared by both persistence backends.
//!
//! ## Owns
//! - `IndexStore` behavioral contract (queue ops, lexical docs, scoped search, coverage)
//! - Shared search filter SQL fragment assembly
//!
//! ## Does not own
//! - Backend SQL statements (see `sqlite_index` / `postgres_index`)
//! - Embedding generation or the index worker (see the `clio-index` crate)
//!
//! ## Boundary
//!
//! Changes to the index contract surface should normally require changes here.
//! Changes to driver SQL or embedding should not require changes here.
//!
//! Keep this module focused on the backend-agnostic index contract.

use crate::model::{IndexCoverage, IndexJob, KnnHit, SearchHit};
use clio_types::{AmError, ErrorCode, SearchDomain, TimeAxis};
use std::fmt::Write as _;

pub use crate::lexical_digest::matched_words;

/// Dual-backend index pipeline repository (queue + lexical + scoped search).
///
/// Search visibility policy (both legs, both backends): never a discarded or
/// archived row. Without `as_of`, only the current transaction belief
/// (`tx_until IS NULL`). With `as_of = (axis, instant)`, every row, closed ones
/// included, whose interval on that axis holds the instant. The query applies
/// the rule, so the limit counts visible rows only. Invalidated items keep
/// their index rows for this. Lexical text and vectors are derived state: safe
/// to wipe and rebuild.
pub trait IndexStore: Send + Sync {
    /// Upsert the lexical document for one item (FTS5 row / `content_tsv`).
    ///
    /// `text` is the assembled plaintext; the implementation keys it into
    /// per-term digests under the store's blind-index key before anything is
    /// stored, so the persisted column holds no readable word. Callers pass the
    /// same text they always did: keying is a property of the stored form, not
    /// of the call.
    ///
    /// # Errors
    /// Missing item or storage failures.
    fn put_lexical_doc(&self, bank_id: &str, item_id: &str, text: &str) -> Result<(), AmError>;

    /// Remove the lexical document for one item.
    ///
    /// # Errors
    /// Storage failures.
    fn delete_lexical_doc(&self, bank_id: &str, item_id: &str) -> Result<bool, AmError>;

    /// [`Self::lexical_search_as_of`] over the current belief.
    ///
    /// # Errors
    /// As for that method.
    fn lexical_search(
        &self,
        bank_id: &str,
        query: &str,
        domains: &[SearchDomain],
        limit: usize,
    ) -> Result<Vec<SearchHit>, AmError> {
        self.lexical_search_as_of(bank_id, query, domains, limit, None)
    }

    /// BM25-style lexical search within one bank.
    ///
    /// Ranks best-first with a normalized score (higher = better). The query is
    /// expanded into the same keyed digests the stored form carries before it
    /// reaches SQL, so an indexed word and its query spelling meet, and neither
    /// side exposes the word. Domain and visibility filters are applied
    /// in-query; the fetch widens until the limit is filled or candidates are
    /// exhausted.
    ///
    /// An index with no rows for the bank answers with an empty result without
    /// resolving the blind-index key: nothing can match, so no key is needed.
    /// A non-empty index whose key store cannot produce the key fails loudly
    /// instead of returning an empty page.
    ///
    /// # Errors
    /// Empty bank, empty query, a missing blind-index key on a non-empty
    /// index, or storage failures.
    fn lexical_search_as_of(
        &self,
        bank_id: &str,
        query: &str,
        domains: &[SearchDomain],
        limit: usize,
        as_of: Option<(TimeAxis, &str)>,
    ) -> Result<Vec<SearchHit>, AmError>;

    /// [`Self::dense_search_as_of`] over the current belief.
    ///
    /// # Errors
    /// As for that method.
    fn dense_search(
        &self,
        bank_id: &str,
        query: &[f32],
        domains: &[SearchDomain],
        limit: usize,
    ) -> Result<Vec<KnnHit>, AmError> {
        self.dense_search_as_of(bank_id, query, domains, limit, None)
    }

    /// Cosine KNN within one bank, filtered in-query by domains.
    ///
    /// Returns hits ordered nearest-first (`KnnHit.distance`, lower = better).
    ///
    /// # Errors
    /// Empty bank, dimension mismatch, or storage failures.
    fn dense_search_as_of(
        &self,
        bank_id: &str,
        query: &[f32],
        domains: &[SearchDomain],
        limit: usize,
        as_of: Option<(TimeAxis, &str)>,
    ) -> Result<Vec<KnnHit>, AmError>;

    /// Durable enqueue of one index job (transactional outbox row). Returns
    /// `true` when the row was newly queued.
    ///
    /// An item that is already queued keeps its one row and its place. The row
    /// gets a new version and no failed attempts, because its content is new.
    ///
    /// # Errors
    /// Empty bank/id or storage failures.
    fn enqueue_index_job(&self, bank_id: &str, item_id: &str) -> Result<bool, AmError>;

    /// Due pending jobs (oldest first).
    ///
    /// `backoff_cutoff_ms` (epoch-millis text, matching `last_attempt_at`) skips
    /// rows retried too recently; pass `None` to ignore the retry window (forced
    /// retry). Rows whose `attempts` reached `max_attempts` are never returned:
    /// the worker does not retry them, so they must not hold batch slots ahead of
    /// newer jobs. Pass `u32::MAX` to read every pending row regardless (tests,
    /// backlog reporting).
    ///
    /// # Errors
    /// Storage failures.
    fn pending_index_jobs(
        &self,
        limit: usize,
        backoff_cutoff_ms: Option<&str>,
        max_attempts: u32,
    ) -> Result<Vec<IndexJob>, AmError>;

    /// The pending job for one `(bank, item)`, if it is still queued and due.
    ///
    /// The same due rules as [`Self::pending_index_jobs`]: a row retried after
    /// `backoff_cutoff_ms` and a row whose `attempts` reached `max_attempts` are
    /// never returned. A one-shot write uses this to index the item it just
    /// stored even when an older backlog fills the bounded batch.
    ///
    /// # Errors
    /// Storage failures.
    fn pending_index_job(
        &self,
        bank_id: &str,
        item_id: &str,
        backoff_cutoff_ms: Option<&str>,
        max_attempts: u32,
    ) -> Result<Option<IndexJob>, AmError>;

    /// Remove a completed (or skipped) queue row, unless its version changed
    /// since `job` was read. A changed row waits for the next pass.
    ///
    /// Read `job` before the item's content, so an update between the two reads
    /// costs one more pass and never a lost one. Returns `false` when the row is
    /// newer or gone: another pass may then have indexed newer content first, so
    /// the caller must check that what it wrote is still the item's content.
    ///
    /// # Errors
    /// Storage failures.
    fn finish_index_job(&self, job: &IndexJob) -> Result<bool, AmError>;

    /// Record one failed attempt (increments `attempts`, stamps error + time).
    /// Returns `false` and records nothing when the row's version changed since
    /// `job` was read, or when the row is gone.
    ///
    /// # Errors
    /// Storage failures.
    fn fail_index_job(&self, job: &IndexJob, error: &str) -> Result<bool, AmError>;

    /// Index pipeline coverage (counts only; PII-safe).
    ///
    /// # Errors
    /// Storage failures.
    fn index_coverage(&self, bank_id: Option<&str>) -> Result<IndexCoverage, AmError>;

    /// Open, non-discarded item ids that carry indexable dual content, oldest
    /// first (rebuild sweep order, offset-paginated).
    ///
    /// # Errors
    /// Empty bank or storage failures.
    fn indexable_items(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<String>, AmError>;

    /// Count open, non-discarded items that carry indexable dual content.
    ///
    /// # Errors
    /// Empty bank or storage failures.
    fn count_indexable_items(&self, bank_id: &str) -> Result<u64, AmError>;

    /// Banks that currently hold indexable items (rebuild scopes).
    ///
    /// # Errors
    /// Storage failures.
    fn indexable_banks(&self) -> Result<Vec<String>, AmError>;

    /// Remove derived rows (vectors, lexical docs, queue entries) whose item
    /// row vanished. Returns the number of rows removed.
    ///
    /// When `bank_id` is `Some`, only rows belonging to that bank are touched:
    /// a bank-scoped reindex must never delete derived rows of other banks.
    /// `None` sweeps the whole store.
    ///
    /// # Errors
    /// Storage failures.
    fn cleanup_orphans(&self, bank_id: Option<&str>) -> Result<u64, AmError>;
}

/// Encode one assembled item text into the keyed term digests the index stores.
///
/// Both backends call this from `put_lexical_doc`, so the stored form is
/// produced in exactly one place. The key never leaves the key store as text.
///
/// # Errors
/// The blind-index key cannot be resolved.
pub(crate) fn encode_lexical_document(
    kms: &dyn crate::dek::DekProvider,
    text: &str,
) -> Result<String, AmError> {
    Ok(crate::lexical_digest::keyed_terms(
        // Write path: creating the key here is expected, like any DEK ensure.
        &*kms.ensure_blind_index_key()?,
        text,
    ))
}

/// Expand one query into the keyed term digests the index stores.
///
/// This is the query half of the same transformation
/// [`encode_lexical_document`] applies at index time: an inflected or
/// differently-cased query term produces the digest of the stored base form.
///
/// The key is resolved with the read-path lookup, never the creating ensure:
/// a search must not be able to create key material. When the key store is
/// absent or holds no blind-index slot, the error propagates to the caller
/// instead of degrading into an empty result set.
///
/// # Errors
/// The blind-index key cannot be resolved without creating it.
pub(crate) fn encode_lexical_query(
    kms: &dyn crate::dek::DekProvider,
    query: &str,
) -> Result<String, AmError> {
    Ok(crate::lexical_digest::keyed_terms(
        &*kms.blind_index_key()?,
        query,
    ))
}

/// Build the shared `kind/category/episodic_type` SQL fragment for domains.
///
/// Returns an always-true fragment when `domains` is empty. Both drivers share
/// identical text quoting for these literal columns.
#[must_use]
pub(crate) fn domain_predicate(domains: &[SearchDomain]) -> String {
    if domains.is_empty() {
        return "1 = 1".to_owned();
    }
    let parts: Vec<String> = domains
        .iter()
        .map(|d| {
            let (kind, category, episodic_type) = d.item_predicates();
            let mut frag = format!("(items.kind = '{kind}'");
            if let Some(cat) = category {
                let _ = write!(frag, " AND items.category = '{cat}'");
            }
            if let Some(ety) = episodic_type {
                let _ = write!(frag, " AND items.episodic_type = '{ety}'");
            }
            frag.push(')');
            frag
        })
        .collect();
    format!("({})", parts.join(" OR "))
}

/// The condition an `items` row meets to be a search candidate, under the policy
/// documented on [`IndexStore`]. The second half of `as_of` is the SQL
/// expression for the instant. It must compare as bytes, as recall's own
/// per-candidate check does: `SQLite` text does so by default, Postgres needs
/// `COLLATE "C"`.
#[must_use]
pub(crate) fn candidate_predicate(as_of: Option<(TimeAxis, &str)>) -> String {
    let belief = match as_of {
        None => "items.tx_until IS NULL".to_owned(),
        Some((axis, instant)) => {
            let (from, until) = axis_columns(axis);
            format!(
                "items.{from} <= {instant} AND (items.{until} IS NULL OR {instant} < items.{until})"
            )
        }
    };
    format!("items.discarded_at IS NULL AND items.archived_at IS NULL AND {belief}")
}

/// The start and end columns of one time axis.
#[must_use]
pub(crate) fn axis_columns(axis: TimeAxis) -> (&'static str, &'static str) {
    match axis {
        TimeAxis::Valid => ("valid_from", "valid_until"),
        TimeAxis::Transaction => ("tx_from", "tx_until"),
    }
}

/// Refuse an empty bank id before a query reaches either backend.
///
/// # Errors
/// [`ErrorCode::MissingBank`] when `bank_id` is empty.
pub(crate) fn require_bank(bank_id: &str) -> Result<(), AmError> {
    if bank_id.is_empty() {
        return Err(AmError::new(ErrorCode::MissingBank, "bank is required"));
    }
    Ok(())
}

/// Escape FTS5 query syntax: double embedded quotes and quote each token so
/// user text is treated as terms, not FTS5 operators.
///
/// Tokens are joined with `OR` (any-term match, BM25 ranks the rest). An
/// all-punctuation input yields an empty result rather than syntax errors.
#[must_use]
pub fn fts5_query(query: &str) -> String {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    terms.join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_predicate_shapes() {
        assert_eq!(domain_predicate(&[]), "1 = 1");
        let task = SearchDomain::parse("task").expect("task");
        assert_eq!(
            domain_predicate(&[task]),
            "((items.kind = 'episodic' AND items.episodic_type = 'task'))"
        );
        let multi = domain_predicate(&[SearchDomain::Persona, SearchDomain::Failure]);
        assert!(multi.contains("items.category = 'persona'"));
        assert!(multi.contains("items.episodic_type = 'failure'"));
        assert!(multi.starts_with("(("));
        assert!(multi.contains(" OR "));
    }

    #[test]
    fn fts5_query_escapes_and_joins() {
        assert_eq!(
            fts5_query("ECONNRESET deploy"),
            "\"ECONNRESET\" OR \"deploy\""
        );
        assert_eq!(fts5_query("say \"hi\""), "\"say\" OR \"\"\"hi\"\"\"");
        assert_eq!(fts5_query(""), "");
        // FTS5 syntax characters are inert inside quoted terms.
        assert_eq!(fts5_query("a* (b)"), "\"a*\" OR \"(b)\"");
    }
}

#[cfg(test)]
#[path = "index_store_tests.rs"]
pub(crate) mod index_store_tests;

#[cfg(test)]
#[path = "index_store_discard_tests.rs"]
mod index_store_discard_tests;

#[cfg(test)]
#[path = "index_store_lexical_migration_tests.rs"]
mod index_store_lexical_migration_tests;

#[cfg(test)]
#[path = "index_store_lexical_query_key_tests.rs"]
mod index_store_lexical_query_key_tests;

#[cfg(test)]
#[path = "index_store_lexical_security_tests.rs"]
mod index_store_lexical_security_tests;
