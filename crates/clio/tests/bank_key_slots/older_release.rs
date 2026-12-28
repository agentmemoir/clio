// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what the binary of release 0.3.2 does on a
//! store after this build wrote a key of a bank and a subject into it.
//!
//! ## Owns
//! - The refusal of a 0.3.2 process that starts after that write
//! - The refusal of a 0.3.2 server that was running before it
//! - The refusal of the writes that put content into a row without a key row
//!
//! ## Does not own
//! - A store in the format of that release that only this build runs (`released`)
//! - The restore of an archive of that release (`old_archive_restore`)
//!
//! ## Boundary
//!
//! Changes to what an older release may do on a store of this build should
//! normally require changes here.
//!
//! Every test needs `CLIO_V032_BIN`, the path of a `clio` binary built from the
//! tag `v0.3.2`. Keep this module focused on that binary.

use crate::mcp_http_token_file_support::{Server, bearer, call, post};
use crate::site::{A, Backend, Own, SUBJECT, Site, on_postgres};
use crate::sync_wire_support::TOKEN;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, Output};

const REMEMBER: [&str; 6] = [
    "remember",
    "The user drinks green tea.",
    "--category",
    "persona",
    "--bank",
    A,
];

const BUNDLE: &str = "bundle.json";
const BELIEF: &str = "the user likes green tea";
const REFUSAL: &str = "a newer Clio release wrote this store";

/// The statement the release runs in every write of subject content and in every
/// erasure, before it destroys a key.
const KEY_ROW_OF_THE_RELEASE: &str =
    "INSERT INTO subject_keys (subject_id, dek_ref, status, created_at, updated_at)
     VALUES ('person-1', 'ref', 'active', 't0', 't0')
     ON CONFLICT (subject_id) DO UPDATE SET updated_at = excluded.updated_at";

/// This build writes the subject into the bank, under a key of the bank, and the
/// database then refuses the key row of the release.
fn write_with_this_build(site: &Site) {
    site.write(A);
    assert_ne!(site.slots()[A], SUBJECT);
    let refused = site.execute_unmarked(KEY_ROW_OF_THE_RELEASE).unwrap_err();
    assert!(refused.contains(REFUSAL), "{refused}");
}

/// The binary of the release, checked by the version it prints.
fn release() -> PathBuf {
    let path = std::env::var_os("CLIO_V032_BIN")
        .expect("CLIO_V032_BIN names a clio binary built from the tag v0.3.2");
    let printed = Command::new(&path)
        .arg("--version")
        .output()
        .expect("run the binary CLIO_V032_BIN names");
    let printed = String::from_utf8_lossy(&printed.stdout).into_owned();
    assert_eq!(
        printed.trim(),
        "clio 0.3.2",
        "CLIO_V032_BIN is another build"
    );
    path.into()
}

/// A store the release made and wrote, before this build opens it.
fn store_of_the_release(backend: Backend, name: &str) -> (Site, PathBuf) {
    let release = release();
    let site = backend.site(name);
    let made = site.run_of(&release, Own::Nothing, &REMEMBER);
    assert!(made.status.success(), "{}", text(&made));
    (site, release)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The answer of one tool of `server`, or null when it gave none.
fn tool(server: &Server, name: &str, arguments: Value) -> Value {
    let (_, body) = post(server.port, &call(name, arguments), &bearer(TOKEN));
    serde_json::from_str::<Value>(&body).map_or(Value::Null, |answer| {
        answer["result"]["structuredContent"].clone()
    })
}

pub(crate) fn store(server: &Server, id: &str, subject: &str) -> Value {
    let gist = format!("note {id}");
    tool(
        server,
        "store",
        json!({"item": {"id": id, "subject_id": subject, "gist": gist,
                        "snapshot": {"entity": gist, "amount": 1, "date": "2024-01-01"}},
               "category": "persona", "epistemic_kind": "fact", "bank": A,
               "source_text": format!("The user has {gist} (1 note since 2024-01-01).")}),
    )
}

fn erase(server: &Server, request: &str) -> Value {
    tool(
        server,
        "erase_request",
        json!({"bank": A, "subject_id": SUBJECT, "legal_basis": "GDPR_ART_17",
               "request_id": request, "confirm": true}),
    )
}

/// After this build wrote a key of the bank, a process of the release that
/// starts on the store writes nothing and erases nothing, whichever of the data
/// directory and the key store it has for itself.
fn a_started_release_refuses_the_store(backend: Backend) {
    let (site, release) = store_of_the_release(backend, "older-started");
    write_with_this_build(&site);

    for own in [Own::Nothing, Own::Data, Own::DataAndKeys] {
        let request = format!("started-{own:?}");
        let erase_args = [
            "erase",
            "--subject",
            SUBJECT,
            "--basis",
            "gdpr-art-17",
            "--request",
            &request,
            "--confirm",
            "--actor",
            "harness",
            "--bank",
            A,
        ];
        for args in [&REMEMBER[..], &erase_args[..]] {
            let output = site.run_of(&release, own, args);
            let answer = text(&output);
            assert!(!output.status.success(), "{own:?} {args:?}: {answer}");
            assert!(
                !answer.contains(r#""ok":true"#),
                "{own:?} {args:?}: {answer}"
            );
        }
        let server = site.server_of(&release, own, A);
        if server.port != 0 {
            for answer in [store(&server, "started", SUBJECT), erase(&server, &request)] {
                assert_ne!(answer["ok"], json!(true), "{own:?}: {answer}");
            }
        }
        assert!(site.reads(A), "{own:?}");
    }
}

/// A server of the release that was running before this build wrote a key of the
/// bank answers a write and an erasure of the subject with an error, and the
/// content of the subject still reads. An erasure by this build then finishes,
/// although the refused one left its denial in the erasure journal.
fn a_running_release_server_gets_errors(backend: Backend) {
    let (site, release) = store_of_the_release(backend, "older-running");
    let server = site.server_of(&release, Own::Nothing, A);
    assert_ne!(server.port, 0, "{}", server.stderr_text());
    let before = store(&server, "before", "other");
    assert_eq!(
        before["ok"],
        json!(true),
        "the release serves its own store"
    );

    write_with_this_build(&site);

    for answer in [store(&server, "after", SUBJECT), erase(&server, "running")] {
        assert_ne!(answer["ok"], json!(true), "{answer}");
        assert!(answer["code"].is_string(), "{answer}");
    }
    assert!(site.reads(A));
    site.erase_as_owner(A);
    assert!(!site.reads(A));
}

/// Two writes of the release put subject content into a row without a key row:
/// the restore of a `ciphertext_backup` bundle and the correction of a belief
/// context. Both work until this build writes to the store. After that a server
/// that was running and a process with its own copy of the key store change nothing.
fn no_write_of_the_release_changes_content(backend: Backend) {
    let (site, release) = store_of_the_release(backend, "older-content");
    let of_release = |own, args: &[&str]| {
        let output = site.run_of(&release, own, args);
        (output.status.success(), text(&output))
    };
    let observe = [
        "belief",
        "observe",
        BELIEF,
        "--confidence",
        "0.8",
        "--evidence",
        "run-1",
        "--source",
        "agent_inferred",
        "--subject-id",
        "other",
        "--context",
        "first",
        "--bank",
        A,
    ];
    let export = ["export", "--out", BUNDLE, "--bank", A, "--actor", "harness"];
    let import = [
        "import", "--source", BUNDLE, "--force", "--reason", "restore", "--bank", A, "--actor",
        "harness",
    ];
    for args in [&observe[..], &export[..]] {
        let (done, answer) = of_release(Own::Nothing, args);
        assert!(done, "{args:?}: {answer}");
    }
    site.copy_keys();
    let server = site.server_of(&release, Own::Nothing, A);
    assert_ne!(server.port, 0, "{}", server.stderr_text());
    let restore = || {
        tool(
            &server,
            "import",
            json!({"source": BUNDLE, "force": true, "reason": "restore", "bank": A}),
        )
    };
    let correct = |context: &str| {
        tool(
            &server,
            "correct",
            json!({"item_id": BELIEF, "context": context, "reason": "moved",
                   "confirm": true, "bank": A}),
        )
    };
    for answer in [restore(), correct("second")] {
        assert_eq!(answer["ok"], json!(true), "before: {answer}");
    }
    let (done, answer) = of_release(Own::DataAndKeys, &import);
    assert!(done, "before: {answer}");

    site.write(A);
    let stored = site.sealed_content();

    for answer in [restore(), correct("third")] {
        let answer = answer.to_string();
        assert!(answer.contains(REFUSAL), "{answer}");
    }
    let (done, answer) = of_release(Own::DataAndKeys, &import);
    assert!(!done && answer.contains(REFUSAL), "{answer}");
    assert_eq!(site.sealed_content(), stored);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn sqlite_no_write_of_the_release_changes_content() {
    no_write_of_the_release_changes_content(Backend::Sqlite);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn postgres_no_write_of_the_release_changes_content() {
    on_postgres(no_write_of_the_release_changes_content);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn sqlite_a_started_release_refuses_the_store() {
    a_started_release_refuses_the_store(Backend::Sqlite);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn postgres_a_started_release_refuses_the_store() {
    on_postgres(a_started_release_refuses_the_store);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn sqlite_a_running_release_server_gets_errors() {
    a_running_release_server_gets_errors(Backend::Sqlite);
}

#[test]
#[ignore = "needs CLIO_V032_BIN, a clio binary built from the tag v0.3.2"]
fn postgres_a_running_release_server_gets_errors() {
    on_postgres(a_running_release_server_gets_errors);
}
