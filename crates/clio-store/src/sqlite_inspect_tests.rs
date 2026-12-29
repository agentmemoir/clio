// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the inspector's episodic-type and
//! data-subject filters and the task named on a row, on SQLite, and for the
//! contract the Postgres twin is held to.
//!
//! ## Owns
//! - Filtered rows, filtered totals, and `task_id` assertions
//!
//! ## Does not own
//! - The shared predicate text (`inspect_query_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::history_store::HistoryStore;
use crate::model::{ItemInspectFilter, ItemInspectRow};
use crate::sqlite::sqlite_history_tests::{failure_draft, item, store, task_draft};
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::EpisodicType;

fn rows(store: &impl Store, filter: &ItemInspectFilter) -> (Vec<ItemInspectRow>, usize) {
    let rows = store.inspect_items(filter).expect("rows");
    (rows, store.count_items(filter).expect("count"))
}

fn named(rows: &[ItemInspectRow]) -> Vec<(String, Option<String>)> {
    let mut named: Vec<_> = rows
        .iter()
        .map(|r| (r.item_id.clone(), r.task_id.clone()))
        .collect();
    named.sort();
    named
}

/// The inspector contract both backends answer for the two new filters.
pub(crate) fn assert_filters(store: &(impl Store + HistoryStore)) {
    let bank = unique("inspect-bank");
    let [task_item, failure_item, gist_item] = ["a-task", "b-failure", "c-gist"].map(unique);

    let task = item(&task_item, &bank, EpisodicType::Task, false);
    store
        .commit_task_upsert(&task, &task_draft(&bank, &task_item), "agent")
        .expect("task");
    let mut failure = item(&failure_item, &bank, EpisodicType::Failure, true);
    failure.subject_id = "subject-2".into();
    let mut draft = failure_draft(&bank, &failure_item, 1);
    draft.subject_id = "subject-2".into();
    store
        .commit_failure_record(&failure, &draft, "agent")
        .expect("failure");
    let gist = item(&gist_item, &bank, EpisodicType::Gist, false);
    store.create_memory_item(&gist, "agent").expect("gist");

    let mut filter = ItemInspectFilter::new(&bank);
    let task_id = Some("task-a".to_owned());
    let everything = [
        (task_item.clone(), task_id.clone()),
        (failure_item.clone(), task_id.clone()),
        (gist_item.clone(), None),
    ];
    assert_eq!(named(&rows(store, &filter).0), everything);

    filter.episodic_type = Some(EpisodicType::Task);
    let (found, total) = rows(store, &filter);
    assert_eq!(named(&found), [everything[0].clone()]);
    assert_eq!(total, 1);

    filter.episodic_type = None;
    filter.subject_id = Some("subject-2".into());
    let (found, total) = rows(store, &filter);
    assert_eq!(named(&found), [everything[1].clone()]);
    assert_eq!(total, 1);

    filter.subject_id = Some("subject-1".into());
    filter.limit = 1;
    filter.offset = 1;
    let (found, total) = rows(store, &filter);
    assert_eq!((found.len(), total), (1, 2));

    filter.subject_id = Some("nobody".into());
    filter.offset = 0;
    assert_eq!(rows(store, &filter), (Vec::new(), 0));
}

#[test]
fn sqlite_filters_by_episodic_type_and_subject_and_names_the_task() {
    assert_filters(&store());
}
