// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the task id of an item crosses sync, on SQLite and
//! Postgres.
//!
//! ## Owns
//! - A packaged item that names the task it is stored under
//! - A peer's create that keeps that task, and a later revision that keeps it
//!
//! ## Does not own
//! - The other effects of an item upsert (`apply_items_tests`)
//! - The task id of a task or failure record (`apply_records_tests`)
//!
//! ## Boundary
//!
//! Tests here break when a replica stops holding the task id its peer holds.
//!
//! Test-only. Never compiled into production builds.

use crate::apply::ApplyOutcome;
use crate::apply_fixtures::{env, item};
use crate::bank_marker_fixtures::{Node, on_postgres, on_sqlite};
use crate::client_feed::package::item_mutation;
use crate::client_feed_package_fixtures::plain_cfg;
use crate::copy_owner_fixtures::STAMP;
use crate::credential_fixtures::unique_name;
use crate::protocol::{ENTITY_KIND_ITEM, OP_UPSERT, SyncContent};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LATER: &str = "2026-01-01T00:00:01Z";

/// The wire document of the upsert that packages `id` of the sender.
fn packaged(sender: &crate::client::SyncClientConfig, id: &str) -> Value {
    let stored = sender.store.get_memory_item("b-task-sync", id);
    let stored = stored.expect("read").expect("stored");
    let mutation = item_mutation(sender, &stored, OP_UPSERT).expect("package");
    let SyncContent::Plain(document) = mutation.content else {
        panic!("a plaintext config packages plaintext");
    };
    document
}

#[test]
fn a_packaged_item_names_its_task() {
    let sender = plain_cfg();
    let memory = |id: &str| item("b-task-sync", id, "s-task-sync", STAMP, "a gist");
    sender
        .store
        .create_memory_item_in_task(&memory("named"), "tester", "t-sync")
        .unwrap();
    sender
        .store
        .create_memory_item(&memory("plain"), "tester")
        .unwrap();
    assert_eq!(packaged(&sender, "named")["task_id"], json!("t-sync"));
    assert_eq!(packaged(&sender, "plain").get("task_id"), None);
}

fn a_replica_keeps_the_task_of_its_peer(node: &Node<'_>) {
    let bank = unique_name("b-task-apply");
    let id = format!("{bank}-item");
    let upsert = |mid: &str, stamp: &str, gist: &str, task_id: Option<&str>| {
        let written = item(&bank, &id, "s-task-apply", stamp, gist);
        let mut content = serde_json::to_value(written).expect("item");
        if let Some(task_id) = task_id {
            content["task_id"] = json!(task_id);
        }
        let mid = format!("{bank}-{mid}");
        env(
            &mid,
            &bank,
            ENTITY_KIND_ITEM,
            &id,
            OP_UPSERT,
            stamp,
            "node-2",
            content,
        )
    };
    let held = || {
        let ids = std::slice::from_ref(&id);
        node.store.item_task_ids(&bank, ids).expect("task ids")
    };
    let expected = BTreeMap::from([(id.clone(), "t-peer".to_owned())]);
    let create = upsert("create", STAMP, "first text", Some("t-peer"));
    assert_eq!(node.apply(&create), ApplyOutcome::Applied);
    assert_eq!(held(), expected);
    // A later revision changes the text and keeps the task the item was made under.
    let revise = upsert("revise", LATER, "second text", None);
    assert_eq!(node.apply(&revise), ApplyOutcome::Applied);
    assert_eq!(held(), expected);
}

#[test]
fn sqlite_a_replica_keeps_the_task_of_its_peer() {
    on_sqlite(a_replica_keeps_the_task_of_its_peer);
}

#[test]
fn postgres_a_replica_keeps_the_task_of_its_peer() {
    on_postgres(a_replica_keeps_the_task_of_its_peer);
}
