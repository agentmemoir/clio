// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the bank-wide task and failure pages
//! on SQLite, and for the page contract the Postgres twin is held to.
//!
//! ## Owns
//! - Order, paging, totals, latest-version, and bank-isolation assertions over
//!   `page_tasks` and `page_failures`
//!
//! ## Does not own
//! - The per-task reads (`sqlite_history_read_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::history_store::HistoryStore;
use crate::sqlite::sqlite_history_tests::{failure_draft, item, store, task_draft};
use crate::test_unique::unique;
use clio_types::EpisodicType;

fn add_task(store: &dyn HistoryStore, bank: &str, task_id: &str, day: u8) {
    let item_id = unique("list-task-item");
    let mut carrier = item(&item_id, bank, EpisodicType::Task, false);
    carrier.created_at = format!("2026-06-0{day}T00:00:00Z");
    let mut draft = task_draft(bank, &item_id);
    draft.task_id = task_id.into();
    store
        .commit_task_upsert(&carrier, &draft, "agent")
        .expect("task");
}

fn add_failure(store: &dyn HistoryStore, bank: &str, attempt_n: i64, day: u8) {
    let item_id = unique("list-failure-item");
    let mut carrier = item(&item_id, bank, EpisodicType::Failure, true);
    carrier.created_at = format!("2026-06-0{day}T00:00:00Z");
    store
        .commit_failure_record(&carrier, &failure_draft(bank, &item_id, attempt_n), "agent")
        .expect("failure");
}

fn tasks(
    store: &dyn HistoryStore,
    bank: &str,
    limit: usize,
    offset: usize,
) -> (Vec<String>, usize) {
    let (rows, total) = store.page_tasks(bank, limit, offset).expect("task page");
    let rows = rows.iter().map(|r| format!("{} v{}", r.task_id, r.version));
    (rows.collect(), total)
}

fn attempts(
    store: &dyn HistoryStore,
    bank: &str,
    limit: usize,
    offset: usize,
) -> (Vec<i64>, usize) {
    let (rows, total) = store
        .page_failures(bank, limit, offset)
        .expect("failure page");
    (rows.iter().map(|r| r.attempt_n).collect(), total)
}

/// The page contract both backends answer: newest first, one row per task, and
/// a total that counts the bank and not the page.
pub(crate) fn assert_pages(store: &dyn HistoryStore) {
    let (bank, other) = (unique("list-bank"), unique("list-other"));
    add_task(store, &bank, "old", 1);
    add_task(store, &bank, "redone", 2);
    add_task(store, &bank, "new", 3);
    add_task(store, &bank, "redone", 4);
    add_task(store, &other, "elsewhere", 5);
    add_failure(store, &bank, 2, 3);
    add_failure(store, &bank, 1, 1);
    add_failure(store, &bank, 3, 2);
    add_failure(store, &other, 9, 5);

    let first = vec!["redone v2".to_owned(), "new v1".to_owned()];
    assert_eq!(tasks(store, &bank, 2, 0), (first, 3));
    assert_eq!(tasks(store, &bank, 2, 2), (vec!["old v1".to_owned()], 3));
    assert_eq!(tasks(store, &bank, 2, 3), (Vec::new(), 3));
    assert_eq!(tasks(store, &bank, 2, usize::MAX), (Vec::new(), 3));
    assert_eq!(tasks(store, &bank, 0, 0), (Vec::new(), 3));
    assert_eq!(tasks(store, &unique("list-none"), 2, 0), (Vec::new(), 0));

    assert_eq!(attempts(store, &bank, 2, 0), (vec![2, 3], 3));
    assert_eq!(attempts(store, &bank, 2, 2), (vec![1], 3));
    assert_eq!(attempts(store, &bank, 2, usize::MAX), (Vec::new(), 3));
    assert_eq!(attempts(store, &other, 2, 0), (vec![9], 1));
}

#[test]
fn sqlite_pages_tasks_and_failures_of_one_bank() {
    assert_pages(&store());
}
