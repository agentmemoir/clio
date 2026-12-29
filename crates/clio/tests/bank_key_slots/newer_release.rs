// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what a server of this build answers after a
//! release newer than it gated the store.
//!
//! ## Owns
//! - A gate that refuses the writes of this build
//! - The answer of `retrieve` beside the answer of `store`
//! - The wait for the server to index what it stored
//!
//! ## Does not own
//! - What this build's gate does to an older release (`older_release`)
//!
//! ## Boundary
//!
//! Changes to how this build reports a refusal of its writes should normally
//! require changes here.
//!
//! Keep this module focused on a store that refuses this build.

use crate::mcp_http_token_file_support::{Server, bearer, call, post};
use crate::older_release::store;
use crate::site::{A, Backend, Own, SUBJECT, Site, on_postgres};
use crate::sync_wire_support::TOKEN;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

const REFUSAL: &str = "a newer Clio release wrote this store; upgrade this Clio to use it";

/// Refuse the writes of this build as the gate of a release after it does.
/// `SQLite` then names a function that this build does not register.
fn gate_as_a_newer_release(site: &Site, backend: Backend) {
    for table in ["items", "assoc_edges"] {
        site.execute(&match backend {
            Backend::Sqlite => format!(
                "CREATE TRIGGER newer_{table} BEFORE INSERT ON {table}
                 BEGIN SELECT \"{REFUSAL} (newer)\"(); END"
            ),
            Backend::Postgres => format!(
                "CREATE OR REPLACE FUNCTION newer_gate() RETURNS trigger LANGUAGE plpgsql
                 AS $$ BEGIN RAISE EXCEPTION '{REFUSAL}'; END $$;
                 CREATE TRIGGER newer_{table} BEFORE INSERT ON {table}
                 FOR EACH ROW EXECUTE FUNCTION newer_gate()"
            ),
        });
    }
}

/// The whole JSON-RPC answer of a `retrieve` that hits both stored notes.
fn retrieve(server: &Server) -> Value {
    let request = call("retrieve", json!({"query": "note", "bank": A}));
    let (_, body) = post(server.port, &request, &bearer(TOKEN));
    serde_json::from_str(&body).expect("one JSON answer")
}

/// The URL of an embedding endpoint that fails every request and holds the first
/// one for two seconds. A server that uses it indexes the second note late.
fn late_embedder() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the endpoint");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    std::thread::spawn(move || {
        for (nth, stream) in listener.incoming().enumerate() {
            // Only the first request waits, on its own thread. The others drop at
            // once, so the query of a `retrieve` never waits behind it.
            if nth == 0 {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(2));
                    drop(stream);
                });
            }
        }
    });
    url
}

/// `store` answers before the server indexes the note, and a `retrieve` in
/// between misses it. Wait until both notes are in the keyword index.
fn wait_until_searchable(server: &Server) {
    let request = call("maintenance_status", json!({"bank": A}));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (_, body) = post(server.port, &request, &bearer(TOKEN));
        let status: Value = serde_json::from_str(&body).expect("one JSON answer");
        if status["result"]["structuredContent"]["index"]["lexical_rows"] == json!(2) {
            return;
        }
        assert!(Instant::now() < deadline, "not indexed: {status}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// `retrieve` writes co-activation pairs. A store that refuses that write gets
/// the answer a refused `store` gets, and no retryable JSON-RPC error.
fn a_refused_retrieve_answers_as_store_does(backend: Backend) {
    refused_retrieve(backend, None);
}

fn refused_retrieve(backend: Backend, embedder: Option<&str>) {
    let site = backend.site("newer-release");
    let this_build = Path::new(env!("CARGO_BIN_EXE_clio"));
    let mut command = site.server_command(this_build, Own::Nothing, A);
    if let Some(url) = embedder {
        command.env("CLIO_EMBED_URL", url);
    }
    let server = Server::spawn(command);
    assert_ne!(server.port, 0, "{}", server.stderr_text());
    for id in ["first", "second"] {
        assert_eq!(store(&server, id, SUBJECT)["ok"], json!(true), "{id}");
    }
    wait_until_searchable(&server);
    let before = retrieve(&server);
    let pairs = &before["result"]["structuredContent"]["pairs_reinforced"];
    assert_eq!(pairs, &json!(1), "{before}");

    gate_as_a_newer_release(&site, backend);

    let stored = store(&server, "third", SUBJECT);
    let retrieved = retrieve(&server);
    assert!(retrieved.get("error").is_none(), "{retrieved}");
    for refused in [&stored, &retrieved["result"]["structuredContent"]] {
        assert_eq!(refused["code"], json!("internal"), "{refused}");
        let message = refused["message"].as_str().unwrap_or_default();
        assert!(message.contains(REFUSAL), "{refused}");
    }
}

#[test]
fn sqlite_a_refused_retrieve_answers_as_store_does() {
    a_refused_retrieve_answers_as_store_does(Backend::Sqlite);
}

#[test]
fn sqlite_a_refused_retrieve_waits_for_a_late_index() {
    refused_retrieve(Backend::Sqlite, Some(&late_embedder()));
}

#[test]
fn postgres_a_refused_retrieve_answers_as_store_does() {
    on_postgres(a_refused_retrieve_answers_as_store_does);
}
