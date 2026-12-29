// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for restoring the task id of an imported item: the
//! staged write of the item takes the id the bundle records for it.
//!
//! ## Owns
//! - Matching the bundle's task ids to the ids the staged writes carry
//!
//! ## Does not own
//! - Which rows are staged (`import_apply`, `import_rows`)
//! - The task id of a task or failure carrier (the record write sets it)
//!
//! ## Boundary
//!
//! Changes to how a restore gives an item its task id should normally require
//! changes here. Changes to what an import stages should not.
//!
//! Keep this module focused on restored task ids.

use super::import_apply::import_id;
use crate::bundle::ExportEntities;
use clio_store::BatchWrite;
use std::collections::BTreeMap;

/// Put each staged item write whose item the bundle records a task id for under it.
pub(crate) fn with_item_tasks(
    bank: &str,
    entities: &ExportEntities,
    staged: Vec<BatchWrite>,
) -> Vec<BatchWrite> {
    let recorded = |id: &str| {
        let task_id = entities.item_tasks.get(id)?;
        (!task_id.trim().is_empty()).then_some(task_id.as_str())
    };
    // A restore into another bank derives an item id; an opaque row keeps its own.
    let mut tasks: BTreeMap<String, &str> = entities
        .items
        .iter()
        .filter_map(|item| {
            let written = import_id(bank, &item.bank_id, &item.id);
            Some((written.into_owned(), recorded(&item.id)?))
        })
        .collect();
    tasks.extend(
        entities
            .opaque_items
            .iter()
            .filter_map(|item| Some((item.id.clone(), recorded(&item.id)?))),
    );
    staged
        .into_iter()
        .map(|write| {
            let task_id = write.put_item_id().and_then(|id| tasks.get(id).copied());
            write.in_task(task_id)
        })
        .collect()
}

#[cfg(test)]
#[path = "import_item_tasks_tests.rs"]
mod import_item_tasks_tests;
