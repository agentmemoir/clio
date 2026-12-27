// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite FTS5 side of `IndexStore`.
//!
//! ## Owns
//! - SQLite `items_fts` (FTS5) SQL
//! - SQLite lexical search and domain-filtered dense search with widening fetch
//!
//! ## Does not own
//! - The index contract definition (`index_store`)
//! - The `index_pending` queue SQL (`sqlite_index_queue`)
//! - Embedding generation or worker scheduling (see the `clio-index` crate)
//! - The vector-table orphan sweep (`vector_backend`)
//!
//! ## Boundary
//!
//! Changes to SQLite index SQL should normally require changes here.
//! Changes to the backend-agnostic contract should not require changes here.
//!
//! Keep this module focused on SQLite index SQL.

use crate::erased_row_guard::{holds_live_item_sqlite, item_not_found};
use crate::index_store::{
    IndexStore, candidate_predicate, domain_predicate, encode_lexical_document,
    encode_lexical_query, fts5_query, require_bank,
};
use crate::migrate::IntoAmError;
use crate::model::{IndexCoverage, IndexJob, KnnHit, SearchHit};
use crate::sqlite::SqliteStore;
use crate::sqlite_index_queue;
use crate::sqlite_knn::knn_in_bank;
use crate::subject_slot::begin_subject_write;
use crate::vector_backend;
use clio_types::{AmError, ErrorCode, SearchDomain, TimeAxis};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter};

impl SqliteStore {
    /// Durable idempotent enqueue used by the item write paths (outbox).
    pub(crate) fn enqueue_index_pending(
        &self,
        bank_id: &str,
        item_id: &str,
    ) -> Result<bool, AmError> {
        if bank_id.is_empty() || item_id.is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "bank_id and item_id are required to enqueue an index job",
            ));
        }
        self.with_conn(|conn| sqlite_index_queue::enqueue(conn, bank_id, item_id))
    }
}

impl IndexStore for SqliteStore {
    fn put_lexical_doc(&self, bank_id: &str, item_id: &str, text: &str) -> Result<(), AmError> {
        // The assembled text is keyed into digests here and nowhere else: the
        // plaintext never reaches the FTS table.
        let encoded = encode_lexical_document(self.kms().as_ref(), text)?;
        self.with_conn(|conn| {
            let tx = begin_subject_write(conn, "lexical upsert begin")?;
            if !holds_live_item_sqlite(&tx, bank_id, item_id)? {
                return Err(item_not_found(bank_id, item_id));
            }
            tx.execute(
                "DELETE FROM items_fts WHERE item_id = ?1 AND bank_id = ?2",
                params![item_id, bank_id],
            )
            .am("lexical replace delete")?;
            tx.execute(
                "INSERT INTO items_fts (item_id, bank_id, content_text) VALUES (?1, ?2, ?3)",
                params![item_id, bank_id, encoded],
            )
            .am("lexical insert")?;
            tx.commit().am("lexical commit")?;
            Ok(())
        })
    }

    fn delete_lexical_doc(&self, bank_id: &str, item_id: &str) -> Result<bool, AmError> {
        let n = self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM items_fts WHERE item_id = ?1 AND bank_id = ?2",
                params![item_id, bank_id],
            )
            .am("lexical delete")
        })?;
        Ok(n > 0)
    }

    fn lexical_search_as_of(
        &self,
        bank_id: &str,
        query: &str,
        domains: &[SearchDomain],
        limit: usize,
        as_of: Option<(TimeAxis, &str)>,
    ) -> Result<Vec<SearchHit>, AmError> {
        require_bank(bank_id)?;
        if query.trim().is_empty() {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "lexical query must be non-empty",
            ));
        }
        if limit == 0 {
            return Ok(vec![]);
        }
        // An empty index needs no key: nothing can match, so answer the
        // honest "no results" without touching key material. When rows exist,
        // resolving the key is required, and a missing one fails loudly.
        let has_rows: bool = self.with_conn(|conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM items_fts WHERE bank_id = ?1)",
                params![bank_id],
                |row| row.get::<_, i64>(0),
            )
            .am("lexical index probe")
            .map(|n| n != 0)
        })?;
        if !has_rows {
            return Ok(vec![]);
        }
        let fts_query = fts5_query(&encode_lexical_query(self.kms().as_ref(), query)?);
        if fts_query.is_empty() {
            return Ok(vec![]);
        }
        let dom = domain_predicate(domains);
        let visible = candidate_predicate(as_of.map(|(axis, _)| (axis, "?4")));
        // SQL-level domain/visibility filtering already applies the limit, so
        // this leg never needs the dense widening fetch.
        let sql = format!(
            "SELECT items_fts.item_id, -bm25(items_fts) AS score
             FROM items_fts
             JOIN items ON items.id = items_fts.item_id
                        AND items.bank_id = items_fts.bank_id
             WHERE items_fts MATCH ?1
               AND items_fts.bank_id = ?2
               AND {visible}
               AND {dom}
             ORDER BY rank
             LIMIT ?3"
        );
        let mut binds = vec![
            Value::Text(fts_query),
            Value::Text(bank_id.to_owned()),
            Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)),
        ];
        binds.extend(as_of.map(|(_, instant)| Value::Text(instant.to_owned())));
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&sql).am("lexical prepare")?;
            let mapped = stmt
                .query_map(params_from_iter(binds.iter()), |r| {
                    Ok(SearchHit {
                        item_id: r.get(0)?,
                        score: r.get(1)?,
                    })
                })
                .am("lexical query")?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row.am("lexical row")?);
            }
            Ok(out)
        })
    }

    fn dense_search_as_of(
        &self,
        bank_id: &str,
        query: &[f32],
        domains: &[SearchDomain],
        limit: usize,
        as_of: Option<(TimeAxis, &str)>,
    ) -> Result<Vec<KnnHit>, AmError> {
        require_bank(bank_id)?;
        if limit == 0 {
            return Ok(vec![]);
        }
        self.validate_dims(query)?;
        let dom = domain_predicate(domains);
        let mut fetch = limit.max(1);
        loop {
            let hits = self.with_conn(|conn| knn_in_bank(conn, bank_id, query, fetch, as_of))?;
            let fetched = hits.len();
            let mut out = Vec::new();
            for hit in hits {
                if self.sqlite_item_in_domains(&hit.item_id, bank_id, &dom)? {
                    out.push(hit);
                }
                if out.len() >= limit {
                    return Ok(out);
                }
            }
            if fetched < fetch {
                return Ok(out);
            }
            fetch = fetch.checked_mul(2).expect("dense fetch overflow");
        }
    }

    fn enqueue_index_job(&self, bank_id: &str, item_id: &str) -> Result<bool, AmError> {
        self.enqueue_index_pending(bank_id, item_id)
    }

    fn pending_index_jobs(
        &self,
        limit: usize,
        backoff_cutoff_ms: Option<&str>,
        max_attempts: u32,
    ) -> Result<Vec<IndexJob>, AmError> {
        self.with_conn(|conn| {
            sqlite_index_queue::pending(conn, limit, backoff_cutoff_ms, max_attempts)
        })
    }

    fn pending_index_job(
        &self,
        bank_id: &str,
        item_id: &str,
        backoff_cutoff_ms: Option<&str>,
        max_attempts: u32,
    ) -> Result<Option<IndexJob>, AmError> {
        self.with_conn(|conn| {
            sqlite_index_queue::pending_item(
                conn,
                bank_id,
                item_id,
                backoff_cutoff_ms,
                max_attempts,
            )
        })
    }

    fn finish_index_job(&self, job: &IndexJob) -> Result<bool, AmError> {
        self.with_conn(|conn| sqlite_index_queue::finish(conn, job))
    }

    fn fail_index_job(&self, job: &IndexJob, error: &str) -> Result<bool, AmError> {
        self.with_conn(|conn| sqlite_index_queue::fail(conn, job, error))
    }

    fn index_coverage(&self, bank_id: Option<&str>) -> Result<IndexCoverage, AmError> {
        self.with_conn(|conn| crate::sqlite_coverage::index_coverage_sqlite(conn, bank_id))
    }

    fn indexable_items(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<String>, AmError> {
        require_bank(bank_id)?;
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM items
                     WHERE bank_id = ?1 AND tx_until IS NULL AND discarded_at IS NULL
                     ORDER BY created_at, id LIMIT ?2 OFFSET ?3",
                )
                .am("indexable prepare")?;
            let rows = stmt
                .query_map(params![bank_id, limit as i64, offset as i64], |r| {
                    r.get::<_, String>(0)
                })
                .am("indexable rows")?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.am("indexable row")?);
            }
            Ok(out)
        })
    }

    fn count_indexable_items(&self, bank_id: &str) -> Result<u64, AmError> {
        require_bank(bank_id)?;
        let n: i64 = self.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM items
                 WHERE bank_id = ?1 AND tx_until IS NULL AND discarded_at IS NULL",
                params![bank_id],
                |r| r.get(0),
            )
            .am("indexable count")
        })?;
        Ok(u64::try_from(n.max(0)).unwrap_or(0))
    }

    fn indexable_banks(&self) -> Result<Vec<String>, AmError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT bank_id FROM items
                     WHERE tx_until IS NULL AND discarded_at IS NULL
                     ORDER BY bank_id",
                )
                .am("banks prepare")?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .am("banks rows")?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.am("banks row")?);
            }
            Ok(out)
        })
    }

    fn cleanup_orphans(&self, bank_id: Option<&str>) -> Result<u64, AmError> {
        // FTS5 and outbox tables do not enforce FK cascade; sweep rows whose
        // item is gone. `NOT IN` over an empty items set removes every derived
        // row, which is correct (no items → all derived rows are orphans). A
        // bank scope filters every table by its `bank_id` column; the
        // vector-table leg is the seam's (`vector_backend`).
        let bank_filter = if bank_id.is_some() {
            " AND bank_id = ?1"
        } else {
            ""
        };
        self.with_conn(|conn| {
            let mut removed = vector_backend::sweep_orphan_vector_rows(conn, bank_id)?;
            for table in ["items_fts", "index_pending"] {
                let sql = format!(
                    "DELETE FROM {table} WHERE item_id NOT IN (SELECT id FROM items){bank_filter}"
                );
                let n = match bank_id {
                    Some(bank) => conn.execute(&sql, params![bank]).am("orphan cleanup")?,
                    None => conn.execute(&sql, []).am("orphan cleanup")?,
                };
                removed += n as u64;
            }
            Ok(removed)
        })
    }
}

impl SqliteStore {
    /// Domain membership of one item row. Visibility (current belief, not
    /// discarded, not archived) is the KNN primitive's filter, not this one's.
    fn sqlite_item_in_domains(
        &self,
        item_id: &str,
        bank_id: &str,
        dom: &str,
    ) -> Result<bool, AmError> {
        let sql = format!(
            "SELECT COUNT(*) FROM items
             WHERE id = ?1 AND bank_id = ?2
               AND {dom}"
        );
        let n: i64 = self.with_conn(|conn| {
            conn.query_row(&sql, params![item_id, bank_id], |r| r.get(0))
                .am("dense domain")
        })?;
        Ok(n > 0)
    }
}
#[cfg(test)]
#[path = "sqlite_index_tests.rs"]
mod sqlite_index_tests;
