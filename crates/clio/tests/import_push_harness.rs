// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the end-to-end proof that an older record written
//! on a node that has pushed reaches the other nodes: the nodes run the real binary,
//! and end with the same records.
//!
//! ## Owns
//! - The import of older records after a push, and the pull on a third node
//! - A confidence entry older than the newest one, and the pull on a second node
//!
//! ## Does not own
//! - The push rules of each record kind (`clio-sync`)
//! - The spawned relay and node plumbing (`sync_wire_support`)
//!
//! ## Boundary
//!
//! Tests here break when an older record stays on its node; they never change
//! import, push or pull.
//!
//! Keep this module focused on the write, push and pull sequence.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[path = "common/mod.rs"]
mod common;
#[path = "cross_path_compliance/export_seal_test_support.rs"]
mod export_seal_test_support;
#[path = "sync_wire_support/mod.rs"]
mod sync_wire_support;
use export_seal_test_support::{export_recipient, open_export_seal};
use sync_wire_support::peer::shared_key_file;
use sync_wire_support::{BANK, NodeDir, Relay, TOKEN, clio, expect_ok, json_stdout};

/// The tables that hold one row per synced record.
const TABLES: [&str; 7] = [
    "items",
    "assoc_edges",
    "beliefs",
    "task_records",
    "failure_records",
    "persona_stable_entries",
    "persona_preferences",
];

/// One node: a scratch directory and the address of its store.
struct Node {
    dir: NodeDir,
    db: String,
    sync_key: PathBuf,
}

impl Node {
    fn sqlite(tag: &str, sync_key: &Path) -> Self {
        let dir = NodeDir::new(tag);
        let db = dir.db("store.sqlite").display().to_string();
        let sync_key = sync_key.to_owned();
        Self { dir, db, sync_key }
    }

    fn postgres(tag: &str, url: &str, sync_key: &Path) -> Self {
        let mut node = Self::sqlite(tag, sync_key);
        url.clone_into(&mut node.db);
        node
    }

    fn run(&self, args: &[&str]) -> Value {
        let args = [args, &["--output", "json"]].concat();
        let output = clio(self.dir.path())
            .env("CLIO_SYNC_KEY_FILE", &self.sync_key)
            .env("CLIO_EXPORT_ROOT", self.dir.path())
            .args(&args)
            .args(["--db", &self.db])
            .stdin(Stdio::null())
            .output()
            .expect("spawn clio");
        expect_ok(&args, &output);
        json_stdout(&args, &output)
    }

    fn write(&self, args: &[&str]) -> Value {
        self.run(&[args, &["--bank", BANK]].concat())
    }

    fn sync(&self, verb: &str, relay: &Relay) -> Value {
        let remote = relay.remote();
        self.run(&[
            "sync", verb, "--remote", remote, "--token", TOKEN, "--banks", BANK,
        ])
    }

    /// Write one record of every kind, with texts named after `tag`.
    fn write_every_kind(&self, tag: &str) {
        let item = |text: &str| {
            let stored = self.write(&["remember", text, "--category", "task_spec"]);
            stored["id"].as_str().expect("item id").to_owned()
        };
        let first = item(&format!("{tag} printer stands on floor three"));
        let second = item(&format!("{tag} meeting starts at nine on Monday"));
        self.write(&["graph", "link", &first, &second, "--relationship", "about"]);
        let service = format!("{tag}-service");
        self.write(&["triple", "add", &service, "uses", "queue"]);
        std::thread::sleep(Duration::from_millis(1100));
        let end = "2999-01-01T00:00:00Z";
        self.write(&["triple", "end", &service, "uses", "--valid-until", end]);
        self.write(&[
            "belief",
            "observe",
            &format!("{tag} prefers short replies"),
            "--confidence",
            "0.7",
            "--evidence",
            "ev-1",
            "--source",
            "user_stated",
            "--subject-id",
            "s-1",
        ]);
        let task = format!("{tag}-task");
        self.write(&[
            "task",
            "upsert",
            &task,
            "--definition",
            "move the printer",
            "--status",
            "open",
        ]);
        self.write(&[
            "failure",
            "record",
            &task,
            "--attempt-n",
            "1",
            "--what-failed",
            "no cable",
            "--lesson",
            "bring a cable",
        ]);
        self.write(&["persona", "stable", &format!("{tag}_style"), "terse"]);
        self.write(&["persona", "observe", &format!("{tag}_length"), "0.4"]);
    }

    fn counts(&self) -> Vec<(&'static str, u64)> {
        let count = |table: &str| {
            let count = if self.db.starts_with("postgres") {
                let state = clio_store::postgres_target_state(&self.db).expect("measure");
                state.count_of(table)
            } else {
                let state = clio_store::sqlite_file_state(Path::new(&self.db)).expect("measure");
                state.count_of(table)
            };
            count.unwrap_or_default()
        };
        TABLES.iter().map(|table| (*table, count(table))).collect()
    }
}

/// Node b writes and exports. Node a writes later, pushes, imports the bundle of b and
/// pushes twice. Node d pulls.
fn an_import_after_a_push_reaches_a_third_node(a: &Node) {
    let b = Node::sqlite("import-b", &a.sync_key);
    let d = Node::sqlite("import-d", &a.sync_key);
    b.write_every_kind("older");
    b.write(&[
        "export",
        "--out",
        "bundle.json",
        "--actor",
        "system",
        "--content-mode",
        "dsar_plaintext",
        "--readable-export-opt-in",
        "true",
        "--recipient",
        &export_recipient(),
    ]);
    // The change stamps have a resolution of one second.
    std::thread::sleep(Duration::from_millis(1100));
    a.write_every_kind("newer");

    let relay_dir = NodeDir::new("import-relay");
    let relay = Relay::start(&relay_dir, &relay_dir.db("relay.sqlite"));
    a.sync("push", &relay);
    let bundle = a.dir.db("bundle.json");
    let sealed = std::fs::read(b.dir.db("bundle.json")).expect("read the bundle");
    let opened = open_export_seal(&sealed).expect("open the bundle");
    std::fs::write(&bundle, opened).expect("hand the bundle over");
    let bundle = bundle.display().to_string();
    a.write(&["import", "--source", &bundle, "--actor", "system"]);
    a.sync("push", &relay);
    let pushed = a.sync("push", &relay);
    d.sync("pull", &relay);

    let expected = a.counts();
    for (table, count) in &expected {
        assert!(*count >= 2, "{table} holds a record of each node: {count}");
    }
    assert_eq!(d.counts(), expected, "after {pushed}");
}

/// Node a observes a belief and pushes, and node d pulls. Node a then adds an entry
/// with an older time, pushes, and node d pulls again.
fn an_older_confidence_entry_reaches_a_second_node(a: &Node, d: &Node) {
    let relay_dir = NodeDir::new("older-relay");
    let relay = Relay::start(&relay_dir, &relay_dir.db("relay.sqlite"));
    let proposition = "the office prefers short replies";
    let observe = |confidence: &str, evidence: &str, as_of: &[&str]| {
        let entry = [
            "belief",
            "observe",
            proposition,
            "--confidence",
            confidence,
            "--evidence",
            evidence,
            "--source",
            "user_stated",
            "--subject-id",
            "s-1",
        ];
        a.write(&[&entry[..], as_of].concat());
        a.sync("push", &relay);
        d.sync("pull", &relay);
    };
    observe("0.7", "ev-new", &[]);
    observe("0.4", "ev-old", &["--as-of", "2026-01-01T00:00:00Z"]);

    let entries = |node: &Node| node.write(&["belief", "history", proposition])["entries"].clone();
    let expected = entries(a);
    assert_eq!(expected.as_array().map(Vec::len), Some(2), "{expected}");
    assert_eq!(entries(d), expected);
}

#[test]
fn an_older_confidence_entry_reaches_a_second_node_from_sqlite() {
    let keys = NodeDir::new("older-key");
    let sync_key = shared_key_file(keys.path());
    let a = Node::sqlite("older-a", &sync_key);
    let d = Node::sqlite("older-d", &sync_key);
    an_older_confidence_entry_reaches_a_second_node(&a, &d);
}

#[test]
fn an_older_confidence_entry_reaches_a_second_node_from_postgres() {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schemas = [(); 2].map(|()| clio_store::ScopedSchema::new(&url));
    let keys = NodeDir::new("older-key");
    let sync_key = shared_key_file(keys.path());
    let a = Node::postgres("older-a", schemas[0].url(), &sync_key);
    let d = Node::postgres("older-d", schemas[1].url(), &sync_key);
    an_older_confidence_entry_reaches_a_second_node(&a, &d);
}

#[test]
fn an_import_after_a_push_reaches_a_third_node_from_sqlite() {
    let keys = NodeDir::new("import-key");
    let sync_key = shared_key_file(keys.path());
    let a = Node::sqlite("import-a", &sync_key);
    an_import_after_a_push_reaches_a_third_node(&a);
}

#[test]
fn an_import_after_a_push_reaches_a_third_node_from_postgres() {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let schema = clio_store::ScopedSchema::new(&url);
    let keys = NodeDir::new("import-key");
    let sync_key = shared_key_file(keys.path());
    let a = Node::postgres("import-a", schema.url(), &sync_key);
    an_import_after_a_push_reaches_a_third_node(&a);
}
