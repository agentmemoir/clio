// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres bank-wide task and failure lists.
//!
//! ## Owns
//! - The latest-version-per-task and newest-failure queries, their pages, and
//!   the number of rows behind a page
//!
//! ## Does not own
//! - Single-record and per-task reads, or row decryption (see
//!   `postgres_history_read`)
//!
//! ## Boundary
//!
//! Changes to how a bank's tasks or failures are listed should normally require
//! changes here. Changes to a per-task read should not.
//!
//! Keep this module focused on the bank-wide history lists.

use crate::migrate::IntoAmError;
use crate::postgres::PostgresStore;
use crate::postgres_history_read::{FAILURE_COLS, FAILURE_FROM, TASK_COLS, TASK_FROM};
use clio_types::{AmError, FailureRecord, TaskRecord};

impl PostgresStore {
    pub(crate) fn list_tasks_impl(
        &self,
        bank_id: &str,
        subject: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<TaskRecord>, AmError> {
        self.list_task_rows(
            &format!(
                "SELECT {TASK_COLS}, i.content_ciphertext {TASK_FROM}
                 JOIN (SELECT bank_id, task_id, MAX(version) AS mv FROM task_records
                       WHERE bank_id = $1 GROUP BY bank_id, task_id) m
                   ON t.bank_id = m.bank_id AND t.task_id = m.task_id AND t.version = m.mv
                 WHERE ($2::text IS NULL OR t.subject_id = $2)
                 ORDER BY t.created_at DESC, t.task_id LIMIT $3 OFFSET $4"
            ),
            &[
                &bank_id,
                &subject,
                &(limit as i64),
                &i64::try_from(offset).unwrap_or(i64::MAX),
            ],
        )
    }

    pub(crate) fn list_failures_impl(
        &self,
        bank_id: &str,
        subject: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<FailureRecord>, AmError> {
        self.list_failure_rows(
            &format!(
                "SELECT {FAILURE_COLS}, i.content_ciphertext {FAILURE_FROM}
                 WHERE f.bank_id = $1 AND ($2::text IS NULL OR f.subject_id = $2)
                 ORDER BY f.created_at DESC, f.id LIMIT $3 OFFSET $4"
            ),
            &[
                &bank_id,
                &subject,
                &(limit as i64),
                &i64::try_from(offset).unwrap_or(i64::MAX),
            ],
        )
    }

    pub(crate) fn page_tasks_impl(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<TaskRecord>, usize), AmError> {
        let total = self.history_total(
            "SELECT COUNT(DISTINCT task_id) FROM task_records WHERE bank_id = $1",
            bank_id,
        )?;
        Ok((self.list_tasks_impl(bank_id, None, limit, offset)?, total))
    }

    pub(crate) fn page_failures_impl(
        &self,
        bank_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<FailureRecord>, usize), AmError> {
        let total = self.history_total(
            "SELECT COUNT(*) FROM failure_records WHERE bank_id = $1",
            bank_id,
        )?;
        Ok((
            self.list_failures_impl(bank_id, None, limit, offset)?,
            total,
        ))
    }

    /// The number of rows a count query holds for one bank.
    fn history_total(&self, sql: &str, bank_id: &str) -> Result<usize, AmError> {
        let count: i64 = self.with_client(|client| {
            client
                .query_one(sql, &[&bank_id])
                .am("history count")
                .map(|row| row.get(0))
        })?;
        Ok(usize::try_from(count).unwrap_or(0))
    }
}

#[cfg(test)]
#[path = "postgres_history_list_tests.rs"]
mod postgres_history_list_tests;
