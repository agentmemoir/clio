// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for one scratch deployment of the `clio` binary:
//! its store on SQLite or Postgres, the commands a scenario runs against it, and
//! the reads of the key rows and the sealed values it holds.
//!
//! ## Owns
//! - `Backend` and `Site`
//! - The writes, reads, erasures, backups, and transfers of a scenario
//! - The reads of the key rows and of the slots that seal a value
//!
//! ## Does not own
//! - What a scenario asserts (`first_write`, `released`, `carrier`)
//! - The environment of a spawned command (`sync_wire_support`)
//! - The HTTP server process (`mcp_http_token_file_support`)
//!
//! ## Boundary
//!
//! Changes to how a scenario drives the binary should normally require changes
//! here. Changes to what it asserts should not.
//!
//! Keep this module focused on one deployment, with no tests.

use crate::mcp_http_token_file_support::{Server, bearer, call, post};
use crate::sync_wire_support::peer::{ServedPeer, shared_key_file};
use crate::sync_wire_support::{NodeDir, TOKEN, clio, json_stdout, write_credential_store_for};
use clio::store::shared_slot_test_support::{RELEASED_SCHEMA, on_shared_slot};
use clio::store::{ScopedSchema, connect_postgres, lock_pg_test};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const A: &str = "bank-a";
pub const B: &str = "bank-b";
pub const SUBJECT: &str = "person-1";

/// The store a site runs on.
#[derive(Clone, Copy)]
pub enum Backend {
    Sqlite,
    Postgres,
}

/// What a process of another `clio` binary has for itself. The store is the one
/// of the site in every case.
#[derive(Clone, Copy, Debug)]
pub enum Own {
    Nothing,
    /// The data directory and the erasure journal.
    Data,
    /// Those and the key store.
    DataAndKeys,
}

/// Run `scenario` on Postgres, when a server is there or required.
pub fn on_postgres(scenario: fn(Backend)) {
    if clio::store::pg_skip::pg_url_or_skip("the key slots of a bank").is_some() {
        let _guard = lock_pg_test();
        scenario(Backend::Postgres);
    }
}

enum Database {
    Sqlite(PathBuf),
    Postgres(ScopedSchema),
}

/// One deployment: a store, its key store, its journal, and its backups.
pub struct Site {
    database: Database,
    dir: NodeDir,
}

impl Backend {
    /// A new deployment without a store file or a table.
    pub fn site(self, name: &str) -> Site {
        let dir = NodeDir::new(name);
        let database = match self {
            Self::Sqlite => Database::Sqlite(dir.db("clio.db")),
            Self::Postgres => {
                let url = std::env::var("CLIO_DATABASE_URL").expect("the test database");
                Database::Postgres(ScopedSchema::new(&url))
            }
        };
        Site { database, dir }
    }

    /// A deployment in the format of the last release, with the subject in each of
    /// `banks` under one key.
    pub fn released_site(self, name: &str, banks: &[&str]) -> Site {
        let site = self.site(name);
        site.ok(&["triple", "add", "other", "likes", "tea", "--bank", A]);
        site.execute(&on_shared_slot(banks, SUBJECT));
        for bank in banks {
            site.write(bank);
        }
        site.execute(RELEASED_SCHEMA);
        site
    }
}

impl Site {
    pub fn target(&self) -> &str {
        match &self.database {
            Database::Sqlite(path) => path.to_str().expect("the path is UTF-8"),
            Database::Postgres(schema) => schema.url(),
        }
    }

    pub fn execute(&self, sql: &str) {
        self.try_execute(sql).expect("run the statement");
    }

    /// Run a statement the store may refuse, and return the refusal.
    pub fn try_execute(&self, sql: &str) -> Result<(), String> {
        match &self.database {
            Database::Sqlite(path) => rusqlite::Connection::open(path)
                .and_then(|connection| connection.execute_batch(sql))
                .map_err(|refusal| refusal.to_string()),
            Database::Postgres(schema) => {
                schema.execute(sql).map_err(|refusal| refusal.to_string())
            }
        }
    }

    /// The rows of a query over two text columns.
    fn pairs(&self, sql: &str) -> Vec<(String, String)> {
        match &self.database {
            Database::Sqlite(path) => {
                let connection = rusqlite::Connection::open(path).expect("open the store");
                let mut statement = connection.prepare(sql).expect("prepare the read");
                statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .expect("read the rows")
                    .collect::<Result<_, _>>()
                    .expect("read a row")
            }
            Database::Postgres(schema) => connect_postgres(schema.url())
                .expect("connect the schema")
                .query(sql, &[])
                .expect("read the rows")
                .iter()
                .map(|row| (row.get(0), row.get(1)))
                .collect(),
        }
    }

    /// The slot the key row of each bank names for the subject.
    pub fn slots(&self) -> BTreeMap<String, String> {
        self.pairs(&format!(
            "SELECT bank_id, slot FROM subject_bank_keys WHERE subject_id = '{SUBJECT}'"
        ))
        .into_iter()
        .collect()
    }

    /// The slots that seal the triples and the beliefs of the subject in `bank`.
    pub fn sealing_slots(&self, bank: &str) -> BTreeSet<String> {
        self.pairs(&format!(
            "SELECT id, object_ciphertext FROM triples
             WHERE bank_id = '{bank}' AND subject = 'person'
             UNION ALL
             SELECT id, proposition_ciphertext FROM beliefs
             WHERE bank_id = '{bank}' AND subject_id = '{SUBJECT}'"
        ))
        .into_iter()
        .map(|(_, sealed)| {
            let envelope: Value = serde_json::from_str(&sealed).expect("a sealed value");
            envelope["subject_id"].as_str().expect("a slot").to_owned()
        })
        .collect()
    }

    /// Run a statement on the key store.
    pub fn execute_on_keys(&self, sql: &str) {
        rusqlite::Connection::open(self.dir.db("clio.kms.json"))
            .and_then(|keys| keys.execute_batch(sql))
            .expect("run the statement on the key store");
    }

    /// The number of key slots in the key store.
    pub fn key_count(&self) -> i64 {
        rusqlite::Connection::open(self.dir.db("clio.kms.json"))
            .and_then(|keys| keys.query_row("SELECT count(*) FROM slots", [], |row| row.get(0)))
            .expect("count the keys")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = clio(self.dir.path());
        command
            .env("CLIO_EXPORT_ROOT", self.dir.path())
            .env("CLIO_SYNC_KEY_FILE", shared_key_file(self.dir.path()))
            .args(args)
            .args(["--db", self.target(), "--output", "json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Another `clio` binary with the environment of this deployment, apart from
    /// what `own` gives it for itself.
    fn binary(&self, binary: &Path, own: Own) -> Command {
        let ours = self.command(&[]);
        let mut command = Command::new(binary);
        command
            .env_clear()
            .envs(
                ours.get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let apart = self.dir.db("own");
        std::fs::create_dir_all(&apart).expect("the directory of the other process");
        if matches!(own, Own::Data | Own::DataAndKeys) {
            command.env("CLIO_DATA_DIR", &apart).env(
                "CLIO_ERASURE_JOURNAL_FILE",
                apart.join("erasure-journal.json"),
            );
        }
        if matches!(own, Own::DataAndKeys) {
            command.env("CLIO_KMS_FILE", apart.join("clio.kms.json"));
        }
        command
    }

    /// Run `args` with another `clio` binary on the store of this deployment.
    pub fn run_of(&self, binary: &Path, own: Own, args: &[&str]) -> Output {
        self.binary(binary, own)
            .args(args)
            .args(["--db", self.target(), "--output", "json"])
            .output()
            .expect("run the other clio")
    }

    /// The MCP server of another `clio` binary on the store of this deployment,
    /// with a credential that reaches `bank`. Port zero means it did not start.
    pub fn server_of(&self, binary: &Path, own: Own, bank: &str) -> Server {
        let credentials = write_credential_store_for(&self.dir, &[bank]);
        let mut server = self.binary(binary, own);
        server
            .args([
                "mcp",
                "http",
                "--db",
                self.target(),
                "--bind",
                "127.0.0.1:0",
            ])
            .arg("--token-file")
            .arg(credentials)
            .args(["--tools", "all"]);
        Server::spawn(server)
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run clio")
    }

    /// Run a command that must succeed and return its report.
    pub fn ok(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        crate::sync_wire_support::expect_ok(args, &output);
        json_stdout(args, &output)
    }

    /// Start the write of one triple of the subject.
    pub fn start_triple(&self, bank: &str, predicate: &str) -> std::process::Child {
        self.command(&triple(bank, predicate, "tea"))
            .spawn()
            .expect("spawn clio")
    }

    /// Write a triple and a belief of the subject in `bank`.
    pub fn write(&self, bank: &str) {
        self.ok(&triple(bank, "likes", &format!("{bank}-tea")));
        self.ok(&[
            "belief",
            "observe",
            &format!("{bank} drinks tea"),
            "--confidence",
            "0.8",
            "--evidence",
            "run-1",
            "--source",
            "agent_inferred",
            "--subject-id",
            SUBJECT,
            "--bank",
            bank,
        ]);
    }

    /// Whether a write of the subject in `bank` is refused as erased. A bank
    /// that takes the write holds one more triple after it.
    pub fn refuses(&self, bank: &str) -> bool {
        let output = self.run(&triple(bank, "wants", "coffee"));
        let refusal = String::from_utf8_lossy(&output.stderr).into_owned();
        !output.status.success() && refusal.contains("erased_subject")
    }

    /// Whether the values [`Self::write`] stored in `bank` both read back. A
    /// bank that reads one of them alone fails the scenario.
    pub fn reads(&self, bank: &str) -> bool {
        self.reads_from(bank, bank)
    }

    /// The same for the values that `source` wrote and `bank` took over.
    pub fn reads_from(&self, bank: &str, source: &str) -> bool {
        let output = self.run(&["triple", "query", "person", "likes", "--bank", bank]);
        let triple = String::from_utf8_lossy(&output.stdout).contains(&format!("{source}-tea"));
        let belief = self.reads_belief(bank, source);
        assert_eq!(triple, belief, "{bank} reads a triple or a belief alone");
        triple
    }

    /// Whether the belief that `source` wrote reads back in `bank`.
    pub fn reads_belief(&self, bank: &str, source: &str) -> bool {
        let output = self.run(&[
            "belief",
            "history",
            &format!("{source} drinks tea"),
            "--bank",
            bank,
        ]);
        String::from_utf8_lossy(&output.stdout).contains("0.8")
    }

    /// Erase the subject as the local owner, who reaches every bank.
    pub fn erase_as_owner(&self, bank: &str) {
        let report = self.ok(&[
            "erase",
            "--subject",
            SUBJECT,
            "--basis",
            "gdpr-art-17",
            "--request",
            "owner",
            "--confirm",
            "--actor",
            "harness",
            "--bank",
            bank,
        ]);
        let erased = report["erased_banks"].as_array().expect("the erased banks");
        assert!(erased.contains(&json!(bank)), "{report}");
    }

    /// Erase the subject with a credential that reaches `bank` alone.
    pub fn erase_bound_to(&self, bank: &str) -> Value {
        let credentials = write_credential_store_for(&self.dir, &[bank]);
        let command = clio(self.dir.path());
        let env: Vec<(&str, &str)> = command
            .get_envs()
            .filter_map(|(key, value)| Some((key.to_str()?, value?.to_str()?)))
            .collect();
        let credentials = credentials.to_str().expect("the path is UTF-8");
        let server = Server::start_with(
            &[
                "mcp",
                "http",
                "--db",
                self.target(),
                "--bind",
                "127.0.0.1:0",
                "--token-file",
                credentials,
                "--tools",
                "all",
            ],
            &env,
        );
        assert_ne!(server.port, 0, "{}", server.stderr_text());
        let request = call(
            "erase_request",
            json!({"bank": bank, "subject_id": SUBJECT, "legal_basis": "GDPR_ART_17",
                   "request_id": format!("bound-{bank}"), "confirm": true}),
        );
        let (status, body) = post(server.port, &request, &bearer(TOKEN));
        assert_eq!(status, 200, "{body}");
        let answer: Value = serde_json::from_str(&body).expect("one JSON answer");
        answer["result"]["structuredContent"].clone()
    }

    /// Create a backup, verify it, and restore it into `target` with the key file
    /// and the journal of this deployment.
    pub fn back_up_into(&self, target: &Site) {
        std::fs::copy(self.dir.db("keys.key"), target.dir.db("keys.key")).expect("one key file");
        target.ok(&["triple", "add", "other", "likes", "coffee", "--bank", A]);
        let created = self.ok(&["backup", "create"]);
        let id = created["snapshot_id"].as_str().expect("a snapshot id");
        let verified = clio(self.dir.path())
            .args(["backup", "verify", id])
            .output()
            .expect("run clio");
        crate::sync_wire_support::expect_ok(&["backup", "verify", id], &verified);
        let mut restore = clio(self.dir.path());
        let output = restore
            .env("CLIO_KMS_FILE", target.dir.db("clio.kms.json"))
            .args(["backup", "restore", id, "--yes", "--output", "json"])
            .args(["--db", target.target()])
            .stdin(Stdio::null())
            .output()
            .expect("run clio");
        crate::sync_wire_support::expect_ok(&["backup", "restore", id], &output);
    }

    /// Serve `banks` of this deployment to its peers.
    pub fn serve(&self, banks: &[&str]) -> ServedPeer {
        let journal = self.dir.db("erasure-journal.json");
        match &self.database {
            Database::Sqlite(path) => ServedPeer::start_sqlite(&self.dir, path, &journal, banks),
            Database::Postgres(schema) => {
                ServedPeer::start_postgres(&self.dir, schema.url(), &journal, banks)
            }
        }
    }

    /// A file of this deployment that its commands may write.
    pub fn file(&self, name: &str) -> String {
        let path = self.dir.db(name);
        path.to_str().expect("the path is UTF-8").to_owned()
    }
}

/// The command that writes one triple of the subject.
fn triple<'a>(bank: &'a str, predicate: &'a str, object: &'a str) -> [&'a str; 11] {
    [
        "triple",
        "add",
        "person",
        predicate,
        object,
        "--supersede",
        "true",
        "--subject-id",
        SUBJECT,
        "--bank",
        bank,
    ]
}
